//! Prove the crossing independently in each PMMR, including a boundary
//! that opens a new full-sized peak by merging earlier peaks.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use grin_core::{
    core::{Block, SegmentIdentifier, TxKernel},
    ser::{self, DeserializationMode, ProtocolVersion, Readable},
};
use std::{env, fs, path::PathBuf};

fn decode<T: Readable>(mut raw: &[u8], version: ProtocolVersion) -> T {
    let out = ser::deserialize(&mut raw, version, DeserializationMode::Full).unwrap();
    assert!(raw.is_empty());
    out
}
fn synthetic(from: u64, to: u64, seed: u8) -> Builder {
    let mut tree = Builder::starting_at(pos(from));
    for i in from..to {
        tree.push_subtree(
            pos(i),
            Hash::from_vec(&[seed + u8::try_from(i).unwrap(); 32]),
        )
        .unwrap();
    }
    tree
}
fn root(from: u64, to: u64, seed: u8) -> Hash {
    let tree = synthetic(from, to, seed);
    assert_eq!(tree.peaks().len(), 1);
    tree.root()
}

fn segment<T>(h: u8, seed: u8) -> Segment<T> {
    for_interval(h, 0, seed)
}

fn for_interval<T>(h: u8, idx: u64, seed: u8) -> Segment<T> {
    let width = 1u64 << h;
    let start = idx * width;
    Segment::from_parts(
        SegmentIdentifier { height: h, idx },
        vec![top(start, width).unwrap()],
        vec![root(start, start + width, seed)],
        vec![],
        vec![],
        decode(&[0; 8], ProtocolVersion::local()),
    )
}

#[test]
fn every_cut_in_a_32_leaf_tree() {
    Net::Main.enter();
    let live = Bitmap::new();
    let mut total = 0;
    let mut asymmetric = 0;
    let mut single = 0;
    let make = |n: u64, h: u8, seed: u8| {
        let l = n >> h << h;
        let stop = if h == 0 { n } else { l + (1 << h) };
        let mut witness = Vec::new();
        let mut cursor = n;
        while cursor < stop {
            let next = cursor + (1u64 << cursor.trailing_zeros());
            witness.push(root(cursor, next, seed));
            cursor = next;
        }
        (l, stop, witness)
    };
    for n in 1u64..32 {
        let heights = (0u8..=5)
            .filter(|&h| h == 0 || (n >> h << h) != n)
            .collect::<Vec<_>>();
        let o = synthetic(0, n, 1);
        let p = synthetic(0, n, 33);
        for &a in &heights {
            for &b in &heights {
                let (lo, so, wo) = make(n, a, 1);
                let (lp, sp, wp) = make(n, b, 33);
                let out = (a != 0).then(|| for_interval(a, n >> a, 1));
                let proof = (b != 0).then(|| for_interval(b, n >> b, 33));
                let cut = inspect(
                    n,
                    32,
                    &live,
                    (&Pieces::new(), out.as_slice()),
                    (&Pieces::new(), proof.as_slice()),
                )
                .unwrap();
                assert_eq!(cut.coords(), [n, lo, so, lp, sp]);
                let ((o2, at_o), (p2, at_p)) = cut.apply((&o, &p), Some(&(wo, wp))).unwrap();
                assert_eq!((at_o, at_p), (so, sp));
                assert_eq!(o2, synthetic(0, so, 1));
                assert_eq!(p2, synthetic(0, sp, 33));
                total += 1;
                asymmetric += usize::from(a != b);
                single += usize::from((a == 0) != (b == 0));
            }
        }
    }
    assert_eq!((total, asymmetric, single), (862, 702, 258));
}

#[test]
fn independent_trees_and_malformed_witnesses() {
    Net::Main.enter();
    let o = synthetic(0, 5, 1);
    let p = synthetic(0, 5, 33);
    let a = Pieces::new();
    let b = Pieces::new();
    let live = Bitmap::new();
    let out = [segment(3, 1)];
    let proof = [segment(4, 33)];
    let links = (
        vec![root(5, 6, 1), root(6, 8, 1)],
        vec![root(5, 6, 33), root(6, 8, 33), root(8, 16, 33)],
    );
    for (left, right) in [(true, true), (true, false), (false, true), (false, false)] {
        let cut = inspect(
            5,
            16,
            &live,
            (&a, if left { &out } else { &[] }),
            (&b, if right { &proof } else { &[] }),
        )
        .unwrap();
        let os = if left { 8 } else { 5 };
        let ps = if right { 16 } else { 5 };
        assert_eq!(
            cut.coords(),
            [
                5,
                if left { 0 } else { 5 },
                os,
                if right { 0 } else { 5 },
                ps
            ]
        );
        let mut raw = links.clone();
        if !left {
            raw.0.clear()
        }
        if !right {
            raw.1.clear()
        }
        let expected = ((synthetic(0, os, 1), os), (synthetic(0, ps, 33), ps));
        assert_eq!(cut.apply((&o, &p), Some(&raw)).unwrap(), expected);
        assert_eq!(cut.apply((&o, &p), None).is_ok(), !cut.needed());
        raw.0.push(root(8, 16, 1));
        assert!(cut.apply((&o, &p), Some(&raw)).is_err());
    }
    let cut = inspect(5, 16, &live, (&a, &out), (&b, &proof)).unwrap();
    let mut raw = links.clone();
    raw.1.pop();
    assert!(cut.apply((&o, &p), Some(&raw)).is_err());
    raw = links.clone();
    raw.1.swap(0, 1);
    assert!(cut.apply((&o, &p), Some(&raw)).is_err());
    raw = links.clone();
    std::mem::swap(&mut raw.0[0], &mut raw.1[0]);
    assert!(cut.apply((&o, &p), Some(&raw)).is_err());
    let mut old = Bitmap::new();
    old.add(4);
    let hidden = inspect(5, 16, &old, (&a, &out), (&b, &proof)).unwrap();
    assert!(!hidden.needed());
    assert!(hidden.apply((&o, &p), Some(&links)).is_err());
    assert!(a.extend(o, 5, 16, &old, &synthetic(0, 16, 1)).is_err());
    assert_eq!(p, synthetic(0, 5, 33));
    assert_eq!(check_pairs(&[], &a, &b), Ok(0));
}

#[test]
fn use_local_partition_and_ignore_redundant_hashes() {
    Net::Main.enter();
    let mut parts = Pieces::<RangeProof>::new();
    let mut live = Bitmap::new();
    let stop = 16;
    let mut pruned = segment(4, 1);
    let (_, mut tops, mut hashes, lp, leaves, proof) = pruned.parts();
    tops.insert(0, top(0, 8).unwrap());
    hashes.insert(0, Hash::from_vec(&[53; 32]));
    pruned = Segment::from_parts(
        SegmentIdentifier { height: 4, idx: 0 },
        tops,
        hashes,
        lp,
        leaves,
        proof,
    );
    let segments = [pruned];
    let span = crossing(5, stop, &live, &parts, &segments)
        .unwrap()
        .unwrap();
    assert_eq!(span.right, 16);
    assert_eq!(span.hash, root(0, 16, 1));
    for (l, s) in [(5, 6), (6, 8), (8, 16)] {
        parts
            .nodes
            .insert((pos(l), top(l, s - l).unwrap()), root(l, s, 1));
    }
    assert_eq!(crossing(5, stop, &live, &parts, &segments), Ok(None));
    assert_eq!(
        parts.extend(synthetic(0, 5, 1), 5, stop, &live, &synthetic(0, 16, 1)),
        Ok(3)
    );
    live.add(10);
    assert!(parts
        .extend(synthetic(0, 5, 1), 5, stop, &live, &synthetic(0, 16, 1))
        .is_err());
    assert!(top(1, 4).is_err());
    assert!(top(0, 3).is_err());
    assert!(top(MAX_LEAVES, 2).is_err());
}

fn take<T: Readable>(src: &mut &[u8]) -> T {
    let n = u32::from_be_bytes(src[..4].try_into().unwrap()) as usize;
    let (raw, tail) = src[4..].split_at(n);
    *src = tail;
    decode(raw, ProtocolVersion::local())
}

fn prune_pair<T>(s: Segment<T>, n: u64) -> Segment<T> {
    let (id, hp, h, lp, leaves, proof) = s.parts();
    let (lp, leaves) = lp
        .into_iter()
        .zip(leaves)
        .filter(|(p, _)| *p != pos(n - 1) && *p != pos(n))
        .unzip();
    let (hp, h) = hp
        .into_iter()
        .zip(h)
        .filter(|(p, _)| *p != pos(n - 1) && *p != pos(n))
        .unzip();
    Segment::from_parts(id, hp, h, lp, leaves, proof)
}

fn pair_test(
    kit: &std::path::Path,
    r: &BlockHeader,
    state: &State,
    mut out: Vec<Segment<OutputIdentifier>>,
    mut proof: Vec<Segment<RangeProof>>,
) {
    let n = r.output_mmr_count();
    let raw = fs::read(kit.join(format!(
        "points/{0}/GrinSight-Mainnet-{0}.gsrpoint",
        r.height
    )))
    .unwrap();
    let candidate = Candidate::remote(r, &raw).unwrap();
    use crate::node::range_history::local::{blocks::from_history, gap::context};
    use sha2::{Digest, Sha256};
    let ctx = context(r, &Sha256::digest(&raw).into(), &state.header);
    let source = env::var_os("M6_WIRE")
        .map(PathBuf::from)
        .unwrap_or_else(|| kit.join("m6-wire/vector"));
    let request = fs::read(source.join("request.bin")).unwrap();
    assert_eq!(request.len(), 111);
    assert_eq!(request[39..71], ctx);
    let raw = fs::read(source.join("response.bin")).unwrap();
    assert_eq!(&raw[7..39], Sha256::digest(&request).as_slice());
    assert_eq!(raw.len(), 103);
    assert_eq!(&raw[..7], b"GSZK\x02\x01\xe2");
    let links = (
        vec![Hash::from_vec(&raw[39..71])],
        vec![Hash::from_vec(&raw[71..])],
    );
    assert_eq!(
        out[0]
            .leaf_iter()
            .find(|(i, _)| *i == pos(n))
            .unwrap()
            .1
            .hash_with_index(pos(n)),
        links.0[0]
    );
    assert_eq!(
        proof[0]
            .leaf_iter()
            .find(|(i, _)| *i == pos(n))
            .unwrap()
            .1
            .hash_with_index(pos(n)),
        links.1[0]
    );
    out[0] = prune_pair(out[0].clone(), n);
    proof[0] = prune_pair(proof[0].clone(), n);
    let expected = [n, n - 1, n + 1, n - 1, n + 1];
    assert_eq!(
        plan(&candidate, r, state, &out, &proof).unwrap().coords(),
        expected
    );
    let verify = |w| super::super::verify_with_links(&candidate, r, state, &out, &proof, w);
    assert_eq!(verify(None), Err("m6_boundary_needed"));
    let mut wrong = links.clone();
    std::mem::swap(&mut wrong.0, &mut wrong.1);
    assert_eq!(verify(Some(&wrong)), Err("m6_boundary_parent"));
    let result = verify(Some(&links)).unwrap();
    // Compare both transports at the same N. The block was captured in the
    // public M3/M5 test, so check its entire header here, not its filename.
    let encoded = include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/4149869.block"
    ));
    let block: Block = decode(encoded, ProtocolVersion(1000));
    let headers = fs::read(kit.join("m6-study/to-archive.bin")).unwrap();
    let len = usize::from(u16::from_be_bytes(headers[..2].try_into().unwrap()));
    assert_eq!(
        ser::ser_vec(&block.header, ProtocolVersion::local()).unwrap(),
        headers[2..2 + len]
    );
    let archive = from_history(r, &state.header, expected, &[block]);
    assert_eq!(archive, links);
    let from_blocks = verify(Some(&archive)).unwrap();
    for key in [
        "a_hash",
        "output_root",
        "output_pmmr_root",
        "bitmap_root",
        "range_proof_root",
        "output_set",
        "kept",
        "verified",
        "live_a",
    ] {
        assert_eq!(from_blocks[key], result[key]);
    }
    println!(
        "No detail: m6_boundary_needed; archived block={} bytes; GSZKR and Grin agree",
        encoded.len()
    );
    assert_eq!(result["verified"], 2496);
    assert_eq!(result["kept"], 352502);
    assert_eq!(result["output_set"], output_set(state).unwrap());
    println!(
        "M6 authentic R={} A={} simulated pair pruning {expected:?} wire=111+103 {result}",
        r.height, state.header.height
    );
}

// Replay data derived from historical headers, never an annual M6 receipt.
fn yearly(state: &State, outputs: &[Segment<OutputIdentifier>], dir: &std::path::Path) {
    use crate::node::range_history::local::blocks::from_history;
    let a = &state.header;
    let live = state.bitmap.as_bitmap().unwrap();
    let end = a.output_mmr_count();
    let year = fs::read(dir.join("year.bin")).unwrap();
    let s = &mut year.as_slice();
    let header: BlockHeader = take(s);
    assert_eq!(
        ser::ser_vec(&header, ProtocolVersion::local()).unwrap(),
        ser::ser_vec(a, ProtocolVersion::local()).unwrap()
    );
    let (l, n, stop) = (8_774_144u64, 8_774_167u64, 8_774_176u64);
    let mut read = || {
        assert_eq!(u32::from_be_bytes(s[..4].try_into().unwrap()), 7);
        *s = &s[4..];
        let hashes = (0..7).map(|_| take::<Hash>(s)).collect::<Vec<_>>();
        Builder::from_peaks(pos(l), &hashes).unwrap()
    };
    let mut tree = (read(), read());
    let proofs: Vec<Segment<RangeProof>> =
        (n / 2048..end.div_ceil(2048)).map(|_| take(s)).collect();
    assert_eq!(proofs.len(), 329);
    assert!(s.is_empty());
    drop(year);
    let out = Pieces::collect(outputs, n, end, 15..=15, |s| {
        output_segment_holds(s, a, &live, state.bitmap.root())
    })
    .unwrap();
    let proof = Pieces::collect(&proofs, n, end, 11..=11, |s| {
        rangeproof_segment_holds(s, a, &live)
    })
    .unwrap();
    let cut = inspect(n, end, &live, (&out, outputs), (&proof, &proofs)).unwrap();
    assert_eq!(cut.coords(), [n, l, stop, l, stop]);
    let headers: Vec<BlockHeader> = fs::read(dir.join("headers.bin"))
        .unwrap()
        .chunks_exact(415)
        .map(|raw| decode(raw, ProtocolVersion(1000)))
        .collect();
    assert_eq!(headers.len(), 34);
    assert_eq!(headers[0].range_proof_root, tree.1.root());
    let mut before = None;
    let mut suffix = Vec::new();
    for i in 1..=32 {
        let h = &headers[i];
        assert_eq!(h.prev_hash, headers[i - 1].hash());
        let bytes = fs::read(dir.join("blocks").join(format!("{}.block", h.height))).unwrap();
        let block: Block = decode(&bytes, ProtocolVersion(1000));
        assert_eq!(
            ser::ser_vec(&block.header, ProtocolVersion::local()).unwrap(),
            ser::ser_vec(h, ProtocolVersion::local()).unwrap()
        );
        assert_eq!(block.outputs().len(), 1);
        let o = &block.outputs()[0];
        tree.0.push_leaf(&o.identifier).unwrap();
        tree.1.push_leaf(&o.proof).unwrap();
        assert_eq!(tree.0.size(), h.output_mmr_size);
        assert_eq!(tree.1.root(), h.range_proof_root);
        if h.output_mmr_count() == n {
            before = Some(tree.clone());
        } else if h.output_mmr_count() > n {
            suffix.push(block);
        }
    }
    assert_eq!(suffix.len(), 9);
    let input = before.unwrap();
    let cmp = (&input.0, &input.1);
    assert_eq!(cut.apply(cmp, None), Err("m6_boundary_needed"));
    let links = from_history(&headers[23], a, cut.coords(), &suffix);
    let ref_hashes = fs::read(dir.join("proof-128.bin")).unwrap();
    assert_eq!(ref_hashes.len(), 128);
    assert_eq!((links.0.len(), links.1.len()), (2, 2));
    for (i, pair) in ref_hashes.chunks_exact(64).enumerate() {
        assert_eq!(&pair[..32], links.0[i].as_bytes());
        assert_eq!(&pair[32..], links.1[i].as_bytes());
    }
    let ((o, so), (p, sp)) = cut.apply(cmp, Some(&links)).unwrap();
    assert_eq!((so, sp), (stop, stop));
    assert_eq!((&o, &p), (&tree.0, &tree.1));
    out.extend(o, so, end, &live, &state.outputs).unwrap();
    proof.extend(p, sp, end, &live, &state.rangeproofs).unwrap();
    let first = state.unspent.partition_point(|(p, _)| *p < pos(n));
    assert_eq!(first, 291035);
    let new = &state.unspent[first..];
    assert_eq!(new.len(), 63963);
    let rewards = check_pairs(new, &out, &proof).unwrap();
    println!("Historical peaks (no annual receipt) A={} N={n} L={l} S={stop} blocks=9 hashes=2+2 bytes=128 proof_segments=329 checked={} coinbase={rewards}",a.height,new.len());
}

#[test]
#[ignore = "Public Mainnet fixtures: M6_LAB/segments.bin, M6_BOUNDARY/year.bin, GSZKR_047_KIT"]
fn year_and_pruned_pair() {
    use fly_chain_state::archive::Collector;
    use grin_chain::txhashset::{BitmapChunk, BitmapSegment};
    Net::Main.enter();
    let kit = PathBuf::from(env::var_os("GSZKR_047_KIT").unwrap());
    let lab = PathBuf::from(env::var_os("M6_LAB").unwrap());
    let dir = env::var_os("M6_BOUNDARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| lab.join("../m6-boundary"));
    let raw = fs::read(lab.join("segments.bin")).unwrap();
    let s = &mut raw.as_slice();
    let a: BlockHeader = take(s);
    assert_eq!(
        a.hash().to_hex(),
        "0001b635b9c6e633818277537e9b5d2170a319dd9ab420580e2238df5c16a7df"
    );
    let end = a.output_mmr_count();
    let r: BlockHeader = take(s);
    assert_eq!(r.height, 4149868);
    for _ in 0..40 {
        let _: BlockHeader = take(s);
    }
    let _: Segment<RangeProof> = take(s);
    let mut collector = Collector::new(a.clone());
    assert!(collector.set_output_height(15));
    for _ in 0..end.div_ceil(524288) {
        let b: Segment<BitmapChunk> = take::<BitmapSegment>(s).into();
        collector.add_bitmap(b, take::<Hash>(s)).unwrap();
    }
    let mut wide = Vec::new();
    for j in 0..end.div_ceil(32768) {
        let o: Segment<OutputIdentifier> = take(s);
        if (j + 1) * 32768 > 8774167 {
            wide.push(o.clone());
        }
        collector.add_output(o).unwrap();
    }
    let k: Segment<TxKernel> = take(s);
    let mut outputs = Vec::new();
    let mut proofs = Vec::new();
    for _ in r.output_mmr_count() / 2048..end.div_ceil(2048) {
        outputs.push(take::<Segment<OutputIdentifier>>(s));
        proofs.push(take::<Segment<RangeProof>>(s));
    }
    assert!(s.is_empty());
    drop(raw);
    collector
        .add_rangeproof_tail(proofs.last().unwrap().clone())
        .unwrap();
    collector.add_kernel_tail(k).unwrap();
    let state = collector.finish().unwrap();
    let digest = output_set(&state).unwrap();
    assert_eq!(
        digest,
        "d1d605e3ffca871aef18765a47108895a8e1bcdfe8d7f71d71d28078d1ad1207"
    );
    println!(
        "A={} output_set={digest} roots={}/{} live={}",
        a.height,
        a.output_root.to_hex(),
        a.range_proof_root.to_hex(),
        state.unspent.len()
    );
    pair_test(&kit, &r, &state, outputs, proofs);
    yearly(&state, &wide, &dir);
}
