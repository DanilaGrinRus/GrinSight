//! Offline replay of the public Grin archive export. The fixture format is
//! test-only. Receipts, header continuation, segments, and the range delta
//! all go through their respective production verifiers.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use crate::node::zerorisk::VerifiedPair;
use fly_chain_state::archive::Collector;
use gpu_point::resume::VerifiedPoint;
use grin_chain::txhashset::{BitmapChunk, BitmapSegment};
use grin_core::{
    core::TxKernel,
    ser::{self, DeserializationMode, ProtocolVersion, Readable},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

const NOW: u64 = 2_000_000_000;
const EXPECTED: &str = "d1d605e3ffca871aef18765a47108895a8e1bcdfe8d7f71d71d28078d1ad1207";

impl Candidate {
    // Test-only replay of a published M6. Admission by the wallet is tested
    // separately. Always verify the receipt, bitmap, and both header roots.
    pub(in crate::node) fn verify_reference_range(
        header: &BlockHeader,
        raw: &[u8],
    ) -> Result<Self, &'static str> {
        let started = Instant::now();
        let point = grin_rangeproof_verify::open_point(raw).map_err(|_| "m6_invalid")?;
        let tip = super::super::tip(header);
        let mut bytes = vec![Net::Main.tag()];
        bytes.extend(tip.height.to_be_bytes());
        bytes.extend(tip.hash);
        bytes.extend(raw);
        let candidate = Self {
            verify_ms: started.elapsed().as_millis(),
            net: Net::Main,
            tip,
            point,
            bytes,
        };
        candidate.check_header(Net::Main, header)?;
        Ok(candidate)
    }
}

fn take<T: Readable>(s: &mut &[u8]) -> T {
    let n = u32::from_be_bytes(s[..4].try_into().unwrap()) as usize;
    let (mut raw, rest) = s[4..].split_at(n);
    *s = rest;
    let obj = ser::deserialize(
        &mut raw,
        ProtocolVersion::local(),
        DeserializationMode::Full,
    )
    .unwrap();
    assert!(raw.is_empty());
    obj
}
fn bytes(h: &BlockHeader) -> Vec<u8> {
    ser::ser_vec(h, ProtocolVersion::local()).unwrap()
}

fn file(dir: &Path, h: u64, ext: &str) -> Vec<u8> {
    fs::read(dir.join(format!("{h}/GrinSight-Mainnet-{h}.{ext}"))).unwrap()
}

fn check_headers(kit: &Path, rs: &[BlockHeader], a: &BlockHeader) {
    let mut headers = VerifiedPoint::open(&file(&kit.join("points"), rs[0].height, "gsz")).unwrap();
    assert_eq!(bytes(headers.tip()), bytes(&rs[0]));
    let wire = fs::read(kit.join("m6-study/to-archive.bin")).unwrap();
    let mut rest = wire.as_slice();
    for h in rs[0].height + 1..=a.height {
        let len = usize::from(u16::from_be_bytes(rest[..2].try_into().unwrap()));
        let (raw, tail) = rest[2..].split_at(len);
        rest = tail;
        headers.append(raw, NOW).unwrap();
        assert_eq!(headers.tip().height, h);
        if let Some(r) = rs.iter().find(|r| r.height == h) {
            assert_eq!(bytes(headers.tip()), bytes(r));
        }
    }
    assert!(rest.is_empty());
    assert_eq!(bytes(headers.tip()), bytes(a));
}

fn check_early(state: &State, early: &Segment<RangeProof>) {
    let ba = state.bitmap.as_bitmap().unwrap();
    assert!(rangeproof_segment_holds(early, &state.header, &ba));
    let early_count = |n| {
        state
            .unspent
            .partition_point(|(pos, _)| *pos < pmmr::insertion_to_pmmr_index(n))
    };
    let count = early_count(262079);
    assert_eq!(count, 3389);
    assert_eq!(
        state.unspent[..count]
            .iter()
            .filter(|(_, x)| x.features == OutputFeatures::Coinbase)
            .count(),
        645
    );
    let first = &state.unspent[..early_count(2048)];
    assert_eq!(first.len(), 50);
    assert_eq!(first[0].0, 0);
    let mut out = Pieces::new();
    let mut proof = Pieces::new();
    out.leaves.extend(first.iter().map(|(i, x)| (*i, x)));
    proof.leaves.extend(early.leaf_iter());
    assert_eq!(check_pairs(first, &out, &proof), Ok(34));
    println!(
        "early first_262079_live=3389 coinbase=645 first_2048_native=50 coinbase=34 first_pos=0"
    );
}

#[test]
#[ignore = "Requires GSZKR_047_KIT and M6_LAB (public Grin archive)"]
fn at_archive() {
    Net::Main.enter();
    let dir = PathBuf::from(env::var("M6_LAB").unwrap());
    let kit = PathBuf::from(env::var("GSZKR_047_KIT").unwrap());
    let data = fs::read(dir.join("segments.bin")).unwrap();
    let s = &mut data.as_slice();
    let a: BlockHeader = take(s);
    assert_eq!(a.height, 4152240);
    assert_eq!(
        bytes(&a),
        fs::read(kit.join("m6-study/archive.header")).unwrap()
    );
    let hash = a.hash().to_hex();
    assert_eq!(
        hash,
        "0001b635b9c6e633818277537e9b5d2170a319dd9ab420580e2238df5c16a7df"
    );
    let end = a.output_mmr_count();
    let heights = [4149868u64, 4149869, 4149902, 4149903, 4149904];
    let rs = heights.map(|h| {
        let r: BlockHeader = take(s);
        assert_eq!(h, r.height);
        r
    });
    let mut prev = rs[0].hash();
    for i in 4149869..=4149904 {
        let h: BlockHeader = take(s);
        assert_eq!(h.height, i);
        assert_eq!(h.prev_hash, prev);
        prev = h.hash();
        if let Some(r) = rs.iter().find(|r| r.height == i) {
            assert_eq!(bytes(r), bytes(&h))
        }
    }
    // First segment only for an extra, independent old-coin check.
    let early: Segment<RangeProof> = take(s);
    assert_eq!((early.id().height, early.id().idx), (11, 0));
    let start = rs[0].output_mmr_count();

    check_headers(&kit, &rs, &a);
    assert_eq!(
        (start, end, a.output_mmr_size),
        (9444505, 9447394, 18894778)
    );
    let mut c = Collector::new(a.clone());
    assert!(c.set_output_height(15));
    for idx in 0..end.div_ceil(524288) {
        let b: Segment<BitmapChunk> = take::<BitmapSegment>(s).into();
        let h: Hash = take(s);
        assert_eq!((b.id().height, b.id().idx), (9, idx));
        c.add_bitmap(b, h).unwrap();
    }
    println!("bitmap verified");
    let mut wide = Vec::new();
    for idx in 0..end.div_ceil(32768) {
        let o: Segment<OutputIdentifier> = take(s);
        assert_eq!((o.id().height, o.id().idx), (15, idx));
        if (idx + 1) * 32768 > start {
            assert!(c.verifies_output(&o));
            wide.push(o.clone());
        }
        c.add_output(o).unwrap();
    }
    let k: Segment<TxKernel> = take(s);

    let mut outputs = Vec::new();
    let mut proofs = Vec::new();
    for idx in start / 2048..end.div_ceil(2048) {
        let o: Segment<OutputIdentifier> = take(s);

        let r: Segment<RangeProof> = take(s);
        assert_eq!((o.id().height, o.id().idx), (11, idx));
        assert_eq!((r.id().height, r.id().idx), (11, idx));

        outputs.push(o);
        proofs.push(r);
    }
    assert!(s.is_empty());
    drop(data);
    assert_eq!(proofs.len(), 2);
    c.add_rangeproof_tail(proofs.last().unwrap().clone())
        .unwrap();
    c.add_kernel_tail(k).unwrap();
    let mut state = c.finish().unwrap();
    assert_eq!(state.unspent.len(), 354998);
    assert_eq!(output_set(&state).unwrap(), EXPECTED);
    check_early(&state, &early);
    let cases = [
        (1, 354151, 352502, 1649, 2889, 393, 2496, 2195),
        (1, 354152, 352502, 1650, 2888, 392, 2496, 2195),
        (2, 354184, 352525, 1659, 2852, 379, 2473, 2172),
        (2, 354185, 352526, 1659, 2851, 379, 2472, 2171),
        (2, 354186, 352527, 1659, 2850, 379, 2471, 2170),
    ];
    for (r, (version, live, kept, spent, appended, spent_new, new, rewards)) in rs.iter().zip(cases)
    {
        let h = r.height;
        let read = |ext| file(&kit.join("points"), h, ext);
        let (m3, m5, m51) = (read("gsz"), read("gskpoint"), read("gsk51"));
        let raw = read("gsrpoint");
        let history = VerifiedPair::verify_history(&m3, &m51, NOW);
        let range = Candidate::remote(r, &raw);
        let (p, candidate) = if h == gpu_point::CUT_HEIGHT {
            (history.unwrap(), range.unwrap())
        } else {
            let pair = VerifiedPair::verify_reference_history(&m3, &m5, &m51, NOW).unwrap();
            let candidate = Candidate::verify_reference_range(r, &raw).unwrap();
            assert!(matches!(history, Err(e) if e.kind() == std::io::ErrorKind::InvalidData));
            assert!(matches!(range, Err("m6_invalid")));
            (pair, candidate)
        };
        assert_eq!(bytes(p.header()), bytes(r));
        assert_eq!(p.export_bytes().1, m5);
        assert_eq!(candidate.raw(), raw);
        assert_eq!(candidate.check_header(Net::Main, &a), Err("m6_branch"));
        assert_eq!(
            candidate.check_state(a.height, a.height, |_| None),
            Err("m6_before_archive")
        );
        assert_eq!(
            candidate.check_state(h - 1, h - 1, |_| None),
            Err("m6_waiting_blocks")
        );
        let result = verify(&candidate, r, &state, &wide, &proofs).unwrap();
        println!("M6 fixed {result}");
        assert_eq!(result["output_set"], EXPECTED);
        assert_eq!(result["a_hash"], hash);
        assert_eq!(result["leaves_a"], end);
        assert_eq!(result["live_a"], 354998);
        for (key, expected) in [
            ("version", version),
            ("live_r", live),
            ("kept", kept),
            ("spent", spent),
            ("appended", appended),
            ("spent_new", spent_new),
            ("verified", new),
            ("new_coinbase", rewards),
        ] {
            assert_eq!(result[key], expected, "R={h} {key}");
        }
        if h == 4149903 {
            super::super::local::replay::check(&state, &candidate, r, &wide, &proofs, &early);
            let narrow = verify(&candidate, r, &state, &outputs, &proofs).unwrap();
            for key in [
                "output_set",
                "output_root",
                "range_proof_root",
                "output_pmmr_root",
                "bitmap_root",
                "verified",
                "kept",
            ] {
                assert_eq!(result[key], narrow[key]);
            }
            reject_corruption(&candidate, r, &mut state, &outputs, &proofs);
        }
        if matches!(h, 4149868 | 4149902) {
            let bad = |ext| file(&kit.join("negative"), h, ext);
            let (m3, m5, m51) = (bad("gsz"), bad("gskpoint"), bad("gsk51"));
            assert!(VerifiedPair::verify_history(&m3, &m51, NOW).is_err());
            assert!(
                VerifiedPair::verify_reference_history(&m3, &m5, &m51, NOW).is_err(),
                "accepted mixed package {h}"
            );
            println!("Rejected mixed package R={h}");
        }
    }
}

fn reject_corruption(
    candidate: &Candidate,
    r: &BlockHeader,
    state: &mut State,
    outputs: &[Segment<OutputIdentifier>],
    proofs: &[Segment<RangeProof>],
) {
    let point = &candidate.point;
    let start = point.outputs().leaves();
    let end = state.header.output_mmr_count();
    let live = state.bitmap.as_bitmap().unwrap();
    let mut resurrect = live.clone();
    resurrect.add(u32::try_from((0..start).find(|i| !point.covers(*i)).unwrap()).unwrap());
    assert_eq!(prefix(point, &resurrect, end), Err("m6_resurrected"));
    assert_eq!(prefix(point, &live, start - 1), Err("m6_bounds"));
    let mut old = Bitmap::new();
    for i in 0..start {
        if point.covers(i) {
            old.add(u32::try_from(i).unwrap());
        }
    }
    assert_eq!(
        candidate.check_state(r.height, r.height, |_| Some(old)),
        Ok(())
    );
    let mut altered = r.clone();
    altered.output_mmr_size += 1;
    assert!(verify(candidate, &altered, state, outputs, proofs).is_err());
    altered = r.clone();
    altered.range_proof_root = r.output_root;
    assert!(verify(candidate, &altered, state, outputs, proofs).is_err());
    let size = r.output_mmr_size;
    assert!(frontier(
        size,
        point.proof_peaks(),
        point.outputs().output_pmmr_root()
    )
    .is_err());
    assert!(frontier(
        size,
        point.output_peaks(),
        point.outputs().range_proof_root()
    )
    .is_err());
    assert!(frontier(
        size + 1,
        point.output_peaks(),
        point.outputs().output_pmmr_root()
    )
    .is_err());
    let saved = state.unspent.pop().unwrap();
    assert_eq!(
        verify(candidate, r, state, outputs, proofs),
        Err("m6_archive_count")
    );
    state.unspent.push(saved);
    state.unspent.swap(0, 1);
    assert_eq!(output_set(state), Err("m6_archive_order"));
    state.unspent.swap(0, 1);
    assert_eq!(
        verify(candidate, r, state, outputs, &proofs[1..]),
        Err("m6_segment_count")
    );
    let duplicate = [proofs[0].clone(), proofs[0].clone()];
    assert_eq!(
        verify(candidate, r, state, outputs, &duplicate),
        Err("m6_segment")
    );
    let cut = state.unspent.partition_point(|(pos, _)| *pos < size);
    let expected = &state.unspent[cut..];
    let first = expected[0].0;
    let mut out = Pieces::collect(outputs, start, end, 11..=11, |s| {
        output_segment_holds(s, &state.header, &live, state.bitmap.root())
    })
    .unwrap();
    let mut proof = Pieces::collect(proofs, start, end, 11..=11, |s| {
        rangeproof_segment_holds(s, &state.header, &live)
    })
    .unwrap();
    let mut swapped = expected[..2].to_vec();
    swapped.swap(0, 1);
    assert_eq!(
        check_pairs(&swapped, &out, &proof),
        Err("m6_output_mismatch")
    );
    let first_out = out.leaves.remove(&first).unwrap();
    assert_eq!(
        check_pairs(expected, &out, &proof),
        Err("m6_output_mismatch")
    );
    out.leaves.insert(first, &expected[1].1);
    assert_eq!(
        check_pairs(expected, &out, &proof),
        Err("m6_output_mismatch")
    );
    out.leaves.insert(first, first_out);
    let mut broken = *proof.leaves.remove(&first).unwrap();
    assert_eq!(check_pairs(expected, &out, &proof), Err("m6_proof_missing"));
    let base = frontier(
        size,
        point.proof_peaks(),
        point.outputs().range_proof_root(),
    )
    .unwrap();
    assert!(proof
        .extend(base, start, end, &live, &state.rangeproofs)
        .is_err());
    let mut short = broken;
    short.plen -= 1;
    proof.leaves.insert(first, &short);
    assert_eq!(check_pairs(expected, &out, &proof), Err("m6_proof_missing"));
    broken.proof[32] ^= 1;
    proof.leaves.insert(first, &broken);
    assert_eq!(check_pairs(expected, &out, &proof), Err("m6_native_proof"));
    let mut altered = proofs.to_vec();
    let (id, hp, hs, lp, mut leaves, p) = altered[0].clone().parts();
    leaves[lp.iter().position(|pos| *pos == first).unwrap()].proof[32] ^= 1;
    altered[0] = Segment::from_parts(id, hp, hs, lp, leaves, p);
    assert_eq!(
        verify(candidate, r, state, outputs, &altered),
        Err("m6_segment")
    );
    println!("Rejected header roots, PMMR size, resurrected old leaf, wrong peaks, omitted UTXO, order, missing or duplicate segments, wrong commitment, missing, short and damaged proofs");
}

// Tree mechanics only. Dummy values are never passed off as valid proofs.
#[test]
fn pruned_boundary() {
    Net::Main.enter();
    let mut mmr = Builder::new();
    let mut peaks = vec![mmr.clone()];
    let mut vals = vec![];
    for i in 0..5 {
        let mut x = RangeProof::zero();
        x.plen = 1;
        x.proof[0] = i;
        mmr.push_leaf(&x).unwrap();
        peaks.push(mmr.clone());
        vals.push(x);
    }
    let mut live = Bitmap::new();
    live.add(0);
    live.add(4);
    let mut pieces = Pieces::new();
    pieces
        .leaves
        .insert(pmmr::insertion_to_pmmr_index(4), &vals[4]);
    let mut subtree = Builder::starting_at(pmmr::insertion_to_pmmr_index(2));
    subtree.push_leaf(&vals[2]).unwrap();
    subtree.push_leaf(&vals[3]).unwrap();
    let (top, digest) = subtree.peaks()[0];
    assert_eq!(top, 5);
    pieces
        .nodes
        .insert((pmmr::insertion_to_pmmr_index(2), top), digest);
    assert_eq!(pieces.extend(peaks[2].clone(), 2, 5, &live, &mmr), Ok(1));
    assert!(pieces.extend(peaks[3].clone(), 3, 5, &live, &mmr).is_err());
    live.add(3);
    assert!(pieces.extend(peaks[2].clone(), 2, 5, &live, &mmr).is_err());
    live.remove(3);
    assert!(pieces
        .extend(peaks[2].clone(), 2, 3, &live, &peaks[3])
        .is_err());
    assert!(pieces
        .extend(peaks[2].clone(), 2, 5, &live, &peaks[4])
        .is_err());
    assert_eq!(pieces.extend(mmr.clone(), 5, 5, &live, &mmr), Ok(0));
    println!("OK synthetic pruned_pair crossed_boundary_refused hidden_live_refused overshoot_refused mismatched_target_refused empty_suffix");
}

#[test]
fn empty_new_set_and_exact_segment_boundary() {
    let i = 2048;
    let pieces = Pieces::<RangeProof>::collect(&[], i, i, 11..=12, |_| false).unwrap();
    assert!(Pieces::<RangeProof>::collect(&[], i, i + 1, 11..=12, |_| false).is_err());
    assert_eq!(check_pairs(&[], &Pieces::new(), &pieces), Ok(0));
    let mut live = Bitmap::new();
    live.add(0);
    let mut before = Builder::new();
    let x = RangeProof::zero();
    for _ in 0..i {
        before.push_leaf(&x).unwrap();
    }
    let mut after = before.clone();
    let pos = after.push_leaf(&x).unwrap();
    let mut parts = Pieces::<RangeProof>::new();
    assert_eq!(
        parts.extend(before.clone(), i, i + 1, &live, &after),
        Err("m6_missing_detail")
    );
    parts.nodes.insert((pos, pos), x.hash_with_index(pos));
    // The parent includes a live neighbour. The stored left child is usable.
    let mut neighbour = live.clone();
    neighbour.add(u32::try_from(i + 1).unwrap());
    parts.nodes.insert((pos, pos + 2), Hash::from_vec(&[1; 32]));
    assert_eq!(parts.subtree(i, i + 2, &neighbour).unwrap().2, i + 1);
    assert_eq!(parts.extend(before.clone(), i, i + 1, &live, &after), Ok(1));
    live.add(u32::try_from(i).unwrap());
    assert_eq!(
        parts.extend(before, i, i + 1, &live, &after),
        Err("m6_pruned_live")
    );
}
