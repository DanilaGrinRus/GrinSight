//! Verify the interval between an authenticated M6 point R and a validated
//! PIBD archive A. The caller pins both headers on the selected branch and
//! must recheck them before using the result. No data from Live at tip B
//! enters the check: an output spent after A still needs its proof here.
use super::{native, Bitmap, Candidate, Net, RangeProofPoint};
use fly_chain_state::{
    archive::{
        output_segment_holds, rangeproof_segment_holds, State, LARGE_OUTPUT_HEIGHT,
        SMALL_OUTPUT_HEIGHT,
    },
    mmr::{Builder, MAX_SIZE},
};
use fly_paycore_chain_port::OutputFact;
use grin_core::{
    core::{
        hash::{Hash, HashWriter, Hashed},
        pmmr, BlockHeader, OutputFeatures, OutputIdentifier, Segment,
    },
    ser::{PMMRIndexHashable, Writer},
};
use grin_util::secp::{constants::SINGLE_BULLET_PROOF_SIZE, pedersen::RangeProof};
use grin_util::ToHex;
use serde_json::{json, Value};
use std::{collections::BTreeMap, ops::RangeInclusive, time::Instant};

pub(in crate::node) mod boundary;
#[cfg(test)]
mod tests;

fn frontier(size: u64, peaks: &[[u8; 32]], root: [u8; 32]) -> Result<Builder, &'static str> {
    let hashes = peaks.iter().map(|p| Hash::from_vec(p)).collect::<Vec<_>>();
    Builder::from_peaks(size, &hashes)
        .filter(|tree| tree.root().as_bytes() == root)
        .ok_or("m6_peaks")
}

// Borrow authenticated leaves, especially the original proofs, without
// copying entire segments or expanding the pruned parts of the archive.
struct Pieces<'a, T> {
    leaves: BTreeMap<u64, &'a T>,
    // Several nested nodes can have the same leftmost PMMR position.
    nodes: BTreeMap<(u64, u64), Hash>,
}

impl<T> Pieces<'_, T> {
    fn subtree(&self, i: u64, end: u64, live: &Bitmap) -> Result<(u64, Hash, u64), &'static str> {
        let pos = pmmr::insertion_to_pmmr_index(i);
        let from = u32::try_from(i).map_err(|_| "m6_bounds")?;
        let mut reason = "m6_missing_detail";
        for (&(_, top), &hash) in self.nodes.range((pos, 0)..=(pos, u64::MAX)).rev() {
            let height =
                u32::try_from(pmmr::bintree_postorder_height(top)).map_err(|_| "m6_bounds")?;
            let count = 1u64.checked_shl(height).ok_or("m6_bounds")?;
            let next = i.checked_add(count).ok_or("m6_bounds")?;
            if next > end {
                continue;
            }
            let to = u32::try_from(next).map_err(|_| "m6_bounds")?;
            if live.range_cardinality(from..to) == 0 {
                return Ok((top, hash, next));
            }
            reason = "m6_pruned_live";
        }
        Err(reason)
    }
}

impl<'a, T: PMMRIndexHashable> Pieces<'a, T> {
    fn new() -> Self {
        Self {
            leaves: BTreeMap::new(),
            nodes: BTreeMap::new(),
        }
    }

    fn collect(
        segments: &'a [Segment<T>],
        start: u64,
        end: u64,
        heights: RangeInclusive<u8>,
        holds: impl Fn(&Segment<T>) -> bool,
    ) -> Result<Self, &'static str> {
        let mut pieces = Self::new();
        if start == end && segments.is_empty() {
            return Ok(pieces);
        }
        let height = segments.first().ok_or("m6_missing_segments")?.id().height;
        if start >= end || end > u64::from(u32::MAX) || !heights.contains(&height) {
            return Err("m6_segment_range");
        }
        let capacity = 1u64
            .checked_shl(u32::from(height))
            .ok_or("m6_segment_range")?;
        let idxs = start.checked_div(capacity).ok_or("m6_segment_range")?..end.div_ceil(capacity);
        if u64::try_from(segments.len()).ok() != idxs.end.checked_sub(idxs.start) {
            return Err("m6_segment_count");
        }
        let floor = pmmr::insertion_to_pmmr_index(start);
        let size = pmmr::insertion_to_pmmr_index(end);
        for (idx, seg) in idxs.zip(segments) {
            if seg.id().height != height
                || seg.id().idx != idx
                || !seg.leaf_iter().is_sorted_by(|a, b| a.0 < b.0)
                || !seg.hash_iter().is_sorted_by(|a, b| a.0 < b.0)
                || !holds(seg)
            {
                return Err("m6_segment");
            }
            let (lo, hi) = seg.segment_pos_range(size);
            for (pos, leaf) in seg.leaf_iter() {
                if pos >= floor
                    && (lo..=hi).contains(&pos)
                    && pieces.leaves.insert(pos, leaf).is_some()
                {
                    return Err("m6_duplicate_leaf");
                }
            }
            for (top, hash) in seg.hash_iter() {
                let left = pmmr::bintree_leftmost(top);
                // A coarser hash spanning R cannot be split. Without more
                // detail, extend() will fail exactly at the uncovered leaf.
                if left < floor || top >= size {
                    continue;
                }
                // A pruned parent and its left child start at the same leaf.
                // Retain both. A wider one might include a live leaf.
                if pieces
                    .nodes
                    .insert((left, top), hash)
                    .is_some_and(|old| old != hash)
                {
                    return Err("m6_conflicting_subtree");
                }
            }
        }
        Ok(pieces)
    }

    fn extend(
        &self,
        mut tree: Builder,
        mut i: u64,
        end: u64,
        live: &Bitmap,
        want: &Builder,
    ) -> Result<usize, &'static str> {
        if i > end || end > u64::from(u32::MAX) {
            return Err("m6_bounds");
        }
        let mut subtrees = 0usize;
        while i < end {
            let pos = pmmr::insertion_to_pmmr_index(i);
            if tree.size() != pos {
                return Err("m6_position");
            }
            if let Some(&leaf) = self.leaves.get(&pos) {
                if tree.push_leaf(leaf) != Ok(pos) {
                    return Err("m6_leaf");
                }
                i = i.checked_add(1).ok_or("m6_bounds")?;
            } else {
                let (top, hash, next) = self.subtree(i, end, live)?;
                tree.push_subtree(top, hash).map_err(|_| "m6_subtree")?;
                subtrees = subtrees.checked_add(1).ok_or("m6_bounds")?;
                i = next;
            }
        }
        if tree.size() != pmmr::insertion_to_pmmr_index(end)
            || tree != *want
            || tree.root() != want.root()
        {
            return Err("m6_archive_peaks");
        }
        Ok(subtrees)
    }
}

// Canonical digest shared with the independent native control run. Iterate
// the complete archive bitmap in lockstep to reject gaps and permutations.
fn digest(state: &State, live: &Bitmap) -> Result<String, &'static str> {
    let end = state.header.output_mmr_count();
    if u64::try_from(state.unspent.len()).ok() != Some(live.cardinality()) {
        return Err("m6_archive_count");
    }
    let mut digest = HashWriter::default();
    for (idx, (pos, output)) in live.iter().zip(&state.unspent) {
        let i = u64::from(idx);
        if i >= end || *pos != pmmr::insertion_to_pmmr_index(i) {
            return Err("m6_archive_order");
        }
        digest.write_u64(*pos).map_err(|_| "m6_digest")?;
        digest
            .write_fixed_bytes(output.hash_with_index(*pos).as_bytes())
            .map_err(|_| "m6_digest")?;
    }
    Ok(digest.into_hash().to_hex())
}

pub(super) fn output_set(state: &State) -> Result<String, &'static str> {
    digest(
        state,
        &state.bitmap.as_bitmap().map_err(|_| "m6_archive_bitmap")?,
    )
}

fn prefix(p: &RangeProofPoint, live: &Bitmap, end: u64) -> Result<u64, &'static str> {
    let start = p.outputs().leaves();
    if start > end || end > u64::from(u32::MAX) {
        return Err("m6_bounds");
    }
    let mut kept = 0u64;
    for idx in live.iter() {
        let i = u64::from(idx);
        if i >= end {
            return Err("m6_bounds");
        }
        if i < start {
            if !p.covers(i) {
                return Err("m6_resurrected");
            }
            kept = kept.checked_add(1).ok_or("m6_bounds")?;
        }
    }
    Ok(kept)
}

// The slice is exactly the suffix of the bitmap-checked set at A. Consume
// it in bounded batches. A second occurrence of an old commitment at a
// new position receives the same complete check as any other new output.
fn check_pairs(
    expected: &[(u64, OutputIdentifier)],
    outputs: &Pieces<'_, OutputIdentifier>,
    proofs: &Pieces<'_, RangeProof>,
) -> Result<usize, &'static str> {
    let mut coinbase = 0usize;
    let mut batch = Vec::with_capacity(256);
    let mut prev = None;
    for chunk in expected.chunks(256) {
        batch.clear();
        for (pos, output) in chunk {
            let actual = outputs.leaves.get(pos).ok_or("m6_output_mismatch")?;
            if prev.is_some_and(|p| p >= *pos)
                || actual.commit.0 != output.commit.0
                || actual.features != output.features
            {
                return Err("m6_output_mismatch");
            }
            prev = Some(*pos);
            let proof = proofs
                .leaves
                .get(pos)
                .filter(|rp| rp.plen == SINGLE_BULLET_PROOF_SIZE)
                .ok_or("m6_proof_missing")?;
            let reward = output.features == OutputFeatures::Coinbase;
            coinbase = coinbase
                .checked_add(usize::from(reward))
                .ok_or("m6_bounds")?;
            batch.push(OutputFact {
                commit: output.commit.0,
                proof: proof
                    .proof
                    .get(..SINGLE_BULLET_PROOF_SIZE)
                    .ok_or("m6_proof_missing")?
                    .to_vec(),
                pos: *pos,
                coinbase: reward,
            });
        }
        if !native::verify(&batch) {
            return Err("m6_native_proof");
        }
    }
    Ok(coinbase)
}

#[cfg(test)]
pub(super) fn verify(
    candidate: &Candidate,
    r: &BlockHeader,
    state: &State,
    outputs: &[Segment<OutputIdentifier>],
    proofs: &[Segment<RangeProof>],
) -> Result<Value, &'static str> {
    verify_with_links(candidate, r, state, outputs, proofs, None)
}

pub(super) fn verify_with_links(
    candidate: &Candidate,
    r: &BlockHeader,
    state: &State,
    outputs: &[Segment<OutputIdentifier>],
    proofs: &[Segment<RangeProof>],
    links: Option<&(Vec<Hash>, Vec<Hash>)>,
) -> Result<Value, &'static str> {
    let clock = Instant::now();
    candidate.check_header(Net::Main, r)?;
    let a = &state.header;
    if r.height >= a.height || a.version.0 < 3 || !(1..=MAX_SIZE).contains(&a.output_mmr_size) {
        return Err("m6_archive_header");
    }
    let point = &candidate.point;
    let verified = point.outputs();
    let start = verified.leaves();
    let end = a.output_mmr_count();
    if start > end
        || end > u64::from(u32::MAX)
        || pmmr::insertion_to_pmmr_index(end) != a.output_mmr_size
        || state.outputs.size() != a.output_mmr_size
        || state.rangeproofs.size() != a.output_mmr_size
        || state.rangeproofs.root() != a.range_proof_root
        || (state.outputs.root(), state.bitmap.root()).hash_with_index(a.output_mmr_size)
            != a.output_root
    {
        return Err("m6_archive_roots");
    }
    let out = frontier(
        r.output_mmr_size,
        point.output_peaks(),
        verified.output_pmmr_root(),
    )?;
    let proof = frontier(
        r.output_mmr_size,
        point.proof_peaks(),
        verified.range_proof_root(),
    )?;
    let live = state.bitmap.as_bitmap().map_err(|_| "m6_archive_bitmap")?;
    let kept = prefix(point, &live, end)?;
    let output_set = digest(state, &live)?;
    let new = live
        .cardinality()
        .checked_sub(kept)
        .ok_or("m6_archive_count")?;
    let spent = verified
        .unspent()
        .checked_sub(kept)
        .ok_or("m6_archive_count")?;
    let appended = end.checked_sub(start).ok_or("m6_bounds")?;
    let spent_new = appended.checked_sub(new).ok_or("m6_archive_count")?;
    let cut = state
        .unspent
        .partition_point(|(pos, _)| *pos < r.output_mmr_size);
    let expected = state.unspent.get(cut..).ok_or("m6_archive_count")?;
    if u64::try_from(cut).ok() != Some(kept) || u64::try_from(expected.len()).ok() != Some(new) {
        return Err("m6_archive_count");
    }

    let output_parts = Pieces::collect(
        outputs,
        start,
        end,
        SMALL_OUTPUT_HEIGHT..=LARGE_OUTPUT_HEIGHT,
        |s| output_segment_holds(s, a, &live, state.bitmap.root()),
    )?;
    let proof_parts = Pieces::collect(proofs, start, end, 11..=12, |s| {
        s.leaf_iter()
            .all(|(_, rp)| rp.plen == SINGLE_BULLET_PROOF_SIZE)
            && rangeproof_segment_holds(s, a, &live)
    })?;
    let boundary = boundary::inspect(
        start,
        end,
        &live,
        (&output_parts, outputs),
        (&proof_parts, proofs),
    )?;
    let ((out, oi), (proof, pi)) = boundary.apply((&out, &proof), links)?;
    let pruned_out = output_parts.extend(out, oi, end, &live, &state.outputs)?;
    let pruned_proof = proof_parts.extend(proof, pi, end, &live, &state.rangeproofs)?;
    let native_start = Instant::now();
    let new_coinbase = check_pairs(expected, &output_parts, &proof_parts)?;
    Ok(json!({
        "r": r.height, "a": a.height, "r_hash": r.hash().to_hex(), "a_hash": a.hash().to_hex(),
        "version": point.version() as u8, "leaves_r": start, "leaves_a": end,
        "boundary": {"coords": boundary.coords(), "source":if boundary.needed() {"verified"}else{"not_needed"}},
        "mmr_size": a.output_mmr_size, "live_r": verified.unspent(), "live_a": live.cardinality(),
        "kept": kept, "spent": spent, "appended": appended, "spent_new": spent_new,
        "verified": new, "new_coinbase": new_coinbase, "pruned_out": pruned_out, "pruned_proof": pruned_proof,
        "output_set": output_set, "output_root": a.output_root.to_hex(), "output_pmmr_root": state.outputs.root().to_hex(),
        "bitmap_root": state.bitmap.root().to_hex(), "range_proof_root": a.range_proof_root.to_hex(),
        "native_ms": native_start.elapsed().as_millis(), "bridge_ms": clock.elapsed().as_millis()
    }))
}
