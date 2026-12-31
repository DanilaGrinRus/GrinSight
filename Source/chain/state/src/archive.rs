//! The state at a node's archive point, collected from segments.
//!
//! A node serves its state at one header at a time - the archive header -
//! in segments of four MMRs. Everything taken from a segment is checked
//! against a root in that header, with the node's own segment code; the
//! header itself comes from the verified header chain, never from the node
//! that sends the segments.
//!
//! What is collected is what verifying later blocks needs:
//!
//! * the bitmap of unspent outputs, complete;
//! * the identifiers of the unspent outputs with their positions, complete;
//! * the peaks of the output MMR, from the same segments;
//! * the peaks of the rangeproof MMR and of the kernel MMR, each from the
//!   one last segment of that MMR and its proof.
//!
//! The range proofs themselves and the history of kernels are not needed to
//! verify blocks and are not collected here.
use crate::mmr::{Builder, MmrError};
use croaring::Bitmap;
use grin_chain::pibd_params::{BITMAP_SEGMENT_HEIGHT, KERNEL_SEGMENT_HEIGHT, OUTPUT_SEGMENT_HEIGHT, RANGEPROOF_SEGMENT_HEIGHT};
use grin_chain::txhashset::{BitmapAccumulator, BitmapChunk};
use grin_core::core::hash::Hash;
use grin_core::core::pmmr;
use grin_core::core::{BlockHeader, OutputIdentifier, Segment, SegmentIdentifier, SegmentProof, TxKernel};
use grin_core::ser::{self, PMMRIndexHashable, ProtocolVersion};
use grin_util::secp::pedersen::RangeProof;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Bits in one chunk of the bitmap accumulator.
const CHUNK_BITS: u64 = 1024;

/// Why a segment was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not the segment that is wanted now. Nothing is wrong with the sender.
    NotWanted,
    /// The segment does not verify against the header. Whoever sent it sent
    /// data that is not the state at that header.
    Invalid,
    /// The segment verifies, but this code could not read the peaks out of
    /// it. Nothing is concluded about the sender.
    Unreadable,
    /// All output segments checked separately but the assembled outputs do
    /// not agree with the header and bitmap. No peer is blamed.
    OutputAssembly,
}

/// What is asked for next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wanted {
    /// A segment of the bitmap MMR.
    Bitmap(SegmentIdentifier),
    /// A segment of the output MMR.
    Output(SegmentIdentifier),
    /// The last segment of the rangeproof MMR.
    RangeproofTail(SegmentIdentifier),
    /// The last segment of the kernel MMR.
    KernelTail(SegmentIdentifier),
    /// Everything has been collected.
    Nothing,
}

/// The collected state at the archive header.
#[derive(Clone)]
pub struct State {
    /// The archive header.
    pub header: BlockHeader,
    /// The accumulator of the bitmap of unspent outputs.
    pub bitmap: BitmapAccumulator,
    /// The unspent outputs: position in the output MMR and identifier, in
    /// the order of their positions.
    pub unspent: Vec<(u64, OutputIdentifier)>,
    /// The peaks of the output MMR.
    pub outputs: Builder,
    /// The peaks of the rangeproof MMR.
    pub rangeproofs: Builder,
    /// The peaks of the kernel MMR.
    pub kernels: Builder,
}

/// The largest segments of the output MMR this program collects the state
/// in: 32768 leaves. Nodes cut the output MMR into segments of 2048 leaves
/// (height 11) for one another, but give larger ones when asked, up to
/// this height; a larger segment is checked against the same root in the
/// same way, and the whole tree takes sixteen times fewer requests.
pub const LARGE_OUTPUT_HEIGHT: u8 = 15;
/// The segments of the output MMR every node gives: 2048 leaves.
pub const SMALL_OUTPUT_HEIGHT: u8 = OUTPUT_SEGMENT_HEIGHT;

/// Outputs at the end of the archive whose segments are kept: what a wallet
/// checks by itself after the proof it came with can be no longer than this.
pub const TAIL_OUTPUTS: u64 = 360_448;

/// Authenticated material otherwise lost when the trees are reduced to peaks.
/// A replay rebuilds it from the same checked records, never a success flag.
#[derive(Default)]
pub struct ArchiveTail {
    /// Final checked output segments, in PMMR order.
    pub outputs: Vec<Segment<OutputIdentifier>>,
    /// Final checked proof segment, including pruned subtrees.
    pub proof: Option<Segment<RangeProof>>,
}

/// Collects the state at one archive header, segment by segment, in order.
pub struct Collector {
    pub(crate) tail: ArchiveTail,
    header: BlockHeader,
    bitmap_chunks: u64,
    bitmap_mmr_size: u64,
    bitmap_segments: u64,
    /// The height of the segments the output MMR is collected in.
    output_height: u8,
    output_segments: u64,
    accumulator: BitmapAccumulator,
    chunks_taken: u64,
    next_bitmap: u64,
    claimed_output_root: Option<Hash>,
    bitmap: Option<Bitmap>,
    outputs: Builder,
    next_output: u64,
    #[cfg(feature = "testkit")]
    output_assembly_failures: u8,
    unspent: Vec<(u64, OutputIdentifier)>,
    rangeproofs: Option<Builder>,
    kernels: Option<Builder>,
}

fn segments_for(mmr_size: u64, height: u8) -> u64 {
    u64::try_from(SegmentIdentifier::count_segments_required(mmr_size, height)).unwrap_or(u64::MAX)
}

/// Index of the leaf at position `pos` among the leaves.
fn leaf_index(pos: u64) -> u64 {
    pmmr::n_leaves(pos.saturating_add(1)).saturating_sub(1)
}

/// Run the node's segment check. That code was written for a node that
/// trusts its own data more than this process may: on a segment that makes
/// no sense it can panic. A panic is a segment that does not verify.
fn checked(check: impl FnOnce() -> bool) -> bool {
    catch_unwind(AssertUnwindSafe(check)).unwrap_or(false)
}

/// Grin includes the parent of a completely pruned subtree instead of
/// its contents. This is the only hash allowed outside the segment.
/// Validate before Grin traverses positions or we copy/serialize the proof.
fn segment_shape<T>(segment: &Segment<T>, size: u64) -> bool {
    let id = segment.id();
    if size == 0 || size > i64::MAX as u64 || id.height >= 63
        || id.idx >= segments_for(size, id.height)
        || id.idx.checked_mul(1u64 << id.height).is_none_or(|offset| offset >= pmmr::n_leaves(size))
    {
        return false;
    }
    let (first, last) = segment.segment_pos_range(size);
    if first > last || last >= size {
        return false;
    }
    let family = pmmr::family_branch(last, size);
    let peak = family.last().map_or(last, |&(parent, _)| parent);
    let peaks = pmmr::peaks(size);
    let left = peaks.iter().filter(|&&p| p < first).count();
    let right = usize::from(peaks.iter().any(|&p| p > peak));
    let mut siblings = family.len();
    let mut hashes = segment.hash_iter().map(|(pos, _)| pos).peekable();
    if let Some(pos) = hashes.peek().copied().filter(|&p| p > last) {
        if pos >= size || hashes.nth(1).is_some() || segment.leaf_iter().next().is_some() {
            return false;
        }
        let Some(index) = family.iter().position(|&(parent, _)| parent == pos) else {
            return false;
        };
        siblings = siblings.saturating_sub(index.saturating_add(1));
    } else if !hashes.all(|p| (first..=last).contains(&p)) {
        return false;
    }
    segment.proof().size() == siblings.saturating_add(left).saturating_add(right)
        && segment.leaf_iter().all(|(p, _)| (first..=last).contains(&p) && pmmr::is_leaf(p))
}

/// The hashes of a segment's proof. The proof keeps them to itself; its
/// serialized form is a count and the hashes.
fn proof_hashes<T>(segment: &Segment<T>) -> Option<Vec<Hash>> {
    let bytes = ser::ser_vec(segment.proof(), ProtocolVersion::local()).ok()?;
    let (count, rest) = bytes.split_first_chunk::<8>()?;
    let count = usize::try_from(u64::from_be_bytes(*count)).ok()?;
    let (hashes, remainder) = rest.as_chunks::<32>();
    if hashes.len() != count || !remainder.is_empty() {
        return None;
    }
    Some(hashes.iter().map(|bytes| Hash::from_vec(bytes)).collect())
}

/// Whether the node's check needs the data of the leaf at `pos`: it does
/// if the leaf or its sibling is unspent, and for the very last node of the
/// range. Without a bitmap every leaf is needed.
fn leaf_needed(bitmap: Option<&Bitmap>, pos: u64, mmr_size: u64) -> bool {
    let Some(bitmap) = bitmap else {
        return true;
    };
    let (index, height) = pmmr::peak_map_height(pos);
    // Only a leaf starts an insertion. Keep the general formula for a
    // partial builder whose next position is an internal node.
    let (index, sibling) = if height == 0 {
        (index, Some(index ^ 1))
    } else {
        let index = leaf_index(pos);
        let sibling = if pmmr::is_left_sibling(pos) { index.checked_add(1) } else { index.checked_sub(1) };
        (index, sibling)
    };
    let set = |i: Option<u64>| i.and_then(|i| u32::try_from(i).ok()).is_some_and(|i| bitmap.contains(i));
    set(Some(index)) || set(sibling) || pos.checked_add(1) == Some(mmr_size)
}

/// Whether the subtree under the node at `top` holds no leaf the check
/// needs: no unspent output anywhere in it.
fn subtree_spent(bitmap: Option<&Bitmap>, top: u64, mmr_size: u64) -> bool {
    let Some(bitmap) = bitmap else {
        return false;
    };
    let (last, height) = pmmr::peak_map_height(top);
    if top >= mmr_size || height == 0 || height >= 40 {
        return false;
    }
    // The peak map at a parent is the insertion index of its rightmost leaf.
    let end = last.saturating_add(1);
    let Some(first) = end.checked_sub(1u64 << height) else { return false };
    debug_assert_eq!(first, leaf_index(pmmr::bintree_leftmost(top)));
    match (u32::try_from(first), u32::try_from(end)) {
        (Ok(first), Ok(end)) => bitmap.range_cardinality(first..end) == 0,
        _ => false,
    }
}

/// The largest subtree that begins at the leaf `at` and holds no unspent
/// output, if there is one.
fn largest_spent_from(bitmap: Option<&Bitmap>, at: u64, mmr_size: u64) -> Option<u64> {
    let mut top = at;
    let mut found = None;
    while pmmr::is_left_sibling(top) {
        let (parent, _) = pmmr::family(top);
        if !subtree_spent(bitmap, parent, mmr_size) {
            break;
        }
        top = parent;
        found = Some(parent);
    }
    found
}

/// Where a segment lies: the bitmap of its MMR (none for an MMR that is
/// never pruned), the segment's last position and the size of the MMR.
#[derive(Clone, Copy)]
struct Within<'a> {
    bitmap: Option<&'a Bitmap>,
    segment_last: u64,
    mmr_size: u64,
}

/// For a full segment that lies inside a subtree without unspent outputs
/// which an earlier segment has already brought: the hash the node's check
/// reads from this one - the lowest hash sent on the way from the segment's
/// root up, through subtrees that hold no unspent output.
fn covering_hash<T>(segment: &Segment<T>, within: Within<'_>) -> Option<usize> {
    let Within { bitmap, segment_last, mmr_size } = within;
    let above = pmmr::family_branch(segment_last, mmr_size).into_iter().map(|(parent, _)| parent);
    for pos in std::iter::once(segment_last).chain(above) {
        if !subtree_spent(bitmap, pos, mmr_size) {
            return None;
        }
        if let Some(index) = segment.hash_iter().position(|(p, _)| p == pos) {
            return Some(index);
        }
    }
    None
}

/// Which pieces of a segment were read: indexes into its hashes and into
/// its leaves, ascending.
struct Taken {
    hashes: Vec<usize>,
    leaves: Vec<usize>,
}

#[cfg(feature = "testkit")]
std::thread_local! {
    static RETAINED: std::cell::Cell<(u64,u64)> = const { std::cell::Cell::new((0,0)) };
}

/// Counts of reused and independently reverified segments on this test thread.
#[cfg(feature = "testkit")]
pub fn take_retained_counts() -> (u64,u64) {
    RETAINED.with(|cell| cell.replace((0,0)))
}

impl Taken {
    fn is_identity(&self, hashes: usize, leaves: usize) -> bool {
        self.hashes.iter().copied().eq(0..hashes) && self.leaves.iter().copied().eq(0..leaves)
    }
}

#[test]
fn segment_indices_match_grin_for_leaf_pairs_and_the_last_leaf() {
    let boundaries = (1u32..=48).flat_map(|power| {
        let center = 1u64 << power;
        center.saturating_sub(3)..=center.saturating_add(3)
    });
    for pos in (0..131_072).chain(boundaries) {
        let (map, height) = pmmr::peak_map_height(pos);
        assert_eq!(height, pmmr::bintree_postorder_height(pos));
        if height > 0 {
            assert_eq!(map.saturating_add(1).checked_sub(1u64 << height),
                       Some(leaf_index(pmmr::bintree_leftmost(pos))));
        }
        if height == 0 {
            assert_eq!(map, leaf_index(pos));
            assert_eq!(map ^ 1, if pmmr::is_left_sibling(pos) {
                map.saturating_add(1)
            } else {
                map.saturating_sub(1)
            });
        }
    }
    let mut bitmap = Bitmap::new();
    bitmap.add(1);
    assert!(leaf_needed(Some(&bitmap), 0, 8));
    assert!(leaf_needed(Some(&bitmap), 1, 8));
    assert!(!leaf_needed(Some(&bitmap), 3, 8));
    assert!(leaf_needed(Some(&bitmap), 7, 8));
}

#[test]
fn segment_indices_follow_grin_in_pruned_segments_at_nonzero_offsets() -> Result<(), String> {
    // Debug builds also check every postorder step against peak_map_height.
    for (height, idx) in [(16, 0), (8, 1), (8, 7), (8, 16_383), (8, (1u64 << 27) - 1)] {
        let id = SegmentIdentifier { height, idx };
        let size = pmmr::insertion_to_pmmr_index((idx.saturating_add(1)) << height);
        let proof = ser::deserialize_default(&mut [0u8; 8].as_slice()).map_err(|e| format!("{e:?}"))?;
        let segment = Segment::<BitmapChunk>::from_parts(id, vec![], vec![], vec![], vec![], proof);
        assert_eq!(segment.root(size, Some(&Bitmap::new())), Ok(None));
        assert!(segment.root(size, None).is_err());
    }
    Ok(())
}

#[test]
fn pruned_lookup_matches_the_first_exact_hash() -> Result<(), String> {
    let base = Hash::from_vec(&[1; 32]);
    let other = Hash::from_vec(&[2; 32]);
    for (positions, hashes, expected) in [
        (vec![0, 0, 2], vec![base, other, other], Some((base, 1))),
        (vec![2], vec![other], Some((other, 3))),
        (vec![1], vec![other], None),
        (vec![], vec![], None),
    ] {
        let proof: SegmentProof = ser::deserialize_default(&mut [0u8; 8].as_slice()).map_err(|e| format!("{e:?}"))?;
        let segment = Segment::<BitmapChunk>::from_parts(
            SegmentIdentifier { height: 0, idx: 0 }, positions, hashes, vec![], vec![], proof,
        );
        assert_eq!(segment.first_unpruned_parent(3, Some(&Bitmap::new())).ok(), expected);
    }
    Ok(())
}

#[test]
fn output_reuse_requires_both_exact_sequences() {
    let mut t = Taken { hashes: vec![0, 1], leaves: vec![0, 1] };
    assert!(t.is_identity(2, 2));
    assert!(!t.is_identity(3, 2));
    assert!(!t.is_identity(2, 3));
    t.leaves.reverse();
    assert!(!t.is_identity(2, 2));
    t.leaves.reverse();
    t.hashes[1] = 0;
    assert!(!t.is_identity(2, 2));
    assert!(Taken { hashes: vec![], leaves: vec![0] }.is_identity(0, 1));
}


/// Keep the items at the given ascending indexes.
fn pick<X>(all: Vec<X>, which: &[usize]) -> Vec<X> {
    let mut which = which.iter().peekable();
    all.into_iter()
        .enumerate()
        .filter_map(|(i, item)| which.next_if(|w| **w == i).map(|_| item))
        .collect()
}

/// Feed a segment's hashes and leaves to a builder, taking exactly the
/// pieces the node's check has bound to the root - and no others.
///
/// The check reads the data of a leaf if the leaf or its sibling is
/// unspent. For a stretch without any unspent output it reads one hash:
/// that of the largest subtree without unspent outputs that begins there -
/// or, when that subtree is the whole segment or reaches beyond it, the
/// lowest hash sent on the way from the segment's root up to it. A node
/// that has not pruned its files sends more - every leaf and every hash -
/// and whatever is sent beyond what the check reads is not covered by the
/// check. Such pieces are not read here either: a peer could put anything
/// there.
fn feed<T: PMMRIndexHashable>(
    builder: &mut Builder,
    segment: &Segment<T>,
    within: Within<'_>,
) -> Result<Taken, MmrError> {
    let Within { bitmap, segment_last, mmr_size } = within;
    // Grin exposes zipped iterators. Both callers also check the lengths
    // on extraction, before publishing any change to the builder.
    if !segment.hash_iter().is_sorted_by(|a, b| a.0 < b.0)
        || !segment.leaf_iter().is_sorted_by(|a, b| a.0 < b.0)
    {
        return Err(MmrError::Order);
    }
    // The builder always moves past the chosen position. No later leaf or
    // subtree can need an earlier entry, including on an unpruned node.
    let mut leaves = segment.leaf_iter().enumerate();
    let mut hashes = segment.hash_iter().enumerate();
    let mut taken = Taken {
        hashes: Vec::new(),
        leaves: Vec::new(),
    };
    if builder.size() > segment_last {
        // The segment lies inside a subtree without unspent outputs that
        // came with an earlier segment: a node that has pruned sends the
        // same hash, of the subtree around them, for every segment in it.
        // There is nothing to add - but the check read that hash from this
        // segment too, and whoever keeps the segment must keep it.
        taken.hashes.push(covering_hash(segment, within).ok_or(MmrError::Order)?);
        return Ok(taken);
    }
    // The same hash can come after a node that has not pruned sent the segment
    // before this one whole: then the subtree begins left of here, and takes
    // the place of what is there. Both answers are right, and which nodes give
    // them is chance or somebody's choice; refusing the second stopped the
    // archive for good.
    if let Some(index) = covering_hash(segment, within) {
        if let Some((pos, hash)) = segment.hash_iter().nth(index).filter(|(pos, _)| pmmr::bintree_leftmost(*pos) < builder.size()) {
            builder.push_covering(pos, hash)?;
            taken.hashes.push(index);
            return Ok(taken);
        }
    }
    loop {
        let at = builder.size();
        if at > segment_last || at >= mmr_size {
            return Ok(taken);
        }
        if leaf_needed(bitmap, at, mmr_size) {
            let (index, (_, leaf)) = leaves.find(|(_, (pos, _))| *pos == at).ok_or(MmrError::Order)?;
            builder.push_leaf(leaf)?;
            taken.leaves.push(index);
            continue;
        }
        let largest = largest_spent_from(bitmap, at, mmr_size).ok_or(MmrError::Order)?;
        let lowest = largest.min(segment_last);
        let (index, (pos, hash)) = hashes
            .find(|(_, (pos, _))| {
                (lowest..=largest).contains(pos)
                    && pmmr::bintree_postorder_height(*pos) != 0
                    && pmmr::bintree_leftmost(*pos) == at
            })
            .ok_or(MmrError::Order)?;
        builder.push_subtree(pos, hash)?;
        taken.hashes.push(index);
    }
}

/// A segment with only the pieces that were read.
fn slim<T>(id: SegmentIdentifier, hash_pos: Vec<u64>, hashes: Vec<Hash>, leaf_pos: Vec<u64>, leaves: Vec<T>, proof: SegmentProof, taken: &Taken) -> Segment<T> {
    Segment::from_parts(
        id,
        pick(hash_pos, &taken.hashes),
        pick(hashes, &taken.hashes),
        pick(leaf_pos, &taken.leaves),
        pick(leaves, &taken.leaves),
        proof,
    )
}

/// The peaks of a whole MMR, read from its last segment and that segment's
/// proof. The segment must already have passed the node's check against
/// `root` with the same `bitmap`; the result is accepted only if it hashes
/// to `root` again.
pub fn tail_peaks<T: PMMRIndexHashable>(segment: Segment<T>, mmr_size: u64, bitmap: Option<&Bitmap>, root: Hash) -> Result<Builder, Refused> {
    tail(segment, mmr_size, bitmap, root).map(|(peaks, _)| peaks)
}

/// [`tail_peaks`], and the segment with only the pieces that were read.
fn tail<T: PMMRIndexHashable>(segment: Segment<T>, mmr_size: u64, bitmap: Option<&Bitmap>, root: Hash) -> Result<(Builder, Segment<T>), Refused> {
    let id = segment.id();
    if !segment_shape(&segment, mmr_size) || id.idx.checked_add(1) != Some(segments_for(mmr_size, id.height)) {
        return Err(Refused::NotWanted);
    }
    // for a segment with all its leaves, `last` is the root of its subtree;
    // for a shorter one, the last node of the range
    let (first, last) = segment.segment_pos_range(mmr_size);
    let proof = proof_hashes(&segment).ok_or(Refused::Unreadable)?;
    let mut local = Builder::starting_at(first);
    let taken = feed(&mut local, &segment, Within { bitmap, segment_last: last, mmr_size }).map_err(|_| Refused::Unreadable)?;
    let (_, hash_pos, hashes, leaf_pos, leaves, whole_proof) = segment.parts();
    if hash_pos.len() != hashes.len() || leaf_pos.len() != leaves.len() {
        return Err(Refused::Unreadable);
    }
    let mut proof = proof.into_iter();
    let mut tail: Vec<(u64, Hash)> = local.peaks().to_vec();
    // a full segment is one node; its left siblings up to the peak of its
    // mountain come first in the proof
    let branch = pmmr::family_branch(last, mmr_size);
    if !branch.is_empty() {
        let [(pos, start)] = tail.as_slice() else {
            return Err(Refused::Unreadable);
        };
        if *pos != last {
            return Err(Refused::Unreadable);
        }
        let mut node = *start;
        let mut at = last;
        for (parent, sibling) in branch {
            if sibling >= at {
                // the last segment has nothing to its right
                return Err(Refused::Unreadable);
            }
            let left = proof.next().ok_or(Refused::Unreadable)?;
            node = (left, node).hash_with_index(parent);
            at = parent;
        }
        tail = vec![(at, node)];
    }
    if tail.last().and_then(|(pos, _)| pos.checked_add(1)) != Some(mmr_size) {
        return Err(Refused::Unreadable);
    }
    // then every peak to the left, nearest first
    let mut left: Vec<Hash> = Vec::new();
    for _ in pmmr::peaks(mmr_size).into_iter().filter(|pos| *pos < first) {
        left.push(proof.next().ok_or(Refused::Unreadable)?);
    }
    if proof.next().is_some() {
        return Err(Refused::Unreadable);
    }
    left.reverse();
    left.extend(tail.iter().map(|(_, hash)| *hash));
    let peaks = Builder::from_peaks(mmr_size, &left).ok_or(Refused::Unreadable)?;
    if peaks.root() != root {
        return Err(Refused::Unreadable);
    }
    Ok((peaks, slim(id, hash_pos, hashes, leaf_pos, leaves, whole_proof, &taken)))
}

/// The range proofs of the unspent outputs in one segment of the
/// rangeproof MMR at `header`: `(position, proof)`, in order. `header` must
/// come from the verified header chain, and `bitmap` must be the bitmap of
/// unspent outputs at that header - the state collected there, or carried
/// to there by blocks. The segment is put through the node's check against
/// the root in the header; only proofs that check has bound are given out,
/// and of those only the ones of outputs that are unspent.
pub fn rangeproofs_of(segment: Segment<RangeProof>, header: &BlockHeader, bitmap: &Bitmap) -> Result<Vec<(u64, RangeProof)>, Refused> {
    let id = segment.id();
    if !matches!(id.height, 11 | 12) || id.idx >= segments_for(header.output_mmr_size, id.height) {
        return Err(Refused::NotWanted);
    }
    if !segment_shape(&segment, header.output_mmr_size) || !checked(|| segment.validate(header.output_mmr_size, Some(bitmap), header.range_proof_root).is_ok()) {
        return Err(Refused::Invalid);
    }
    let (first, last) = segment.segment_pos_range(header.output_mmr_size);
    let (_, _, _, leaf_pos, leaves, _) = segment.parts();
    Ok(leaf_pos
        .into_iter()
        .zip(leaves)
        .filter(|(pos, _)| (first..=last).contains(pos) && pmmr::bintree_postorder_height(*pos) == 0)
        .filter(|(pos, _)| u32::try_from(leaf_index(*pos)).is_ok_and(|index| bitmap.contains(index)))
        .collect())
}

/// Whether a segment of the rangeproof MMR - of any height, not only the
/// one this program asks for - holds under `header`, with `bitmap` the
/// verified bitmap of unspent outputs there. For trying what nodes give.
pub fn rangeproof_segment_holds(segment: &Segment<RangeProof>, header: &BlockHeader, bitmap: &Bitmap) -> bool {
    segment_shape(segment, header.output_mmr_size)
        && checked(|| segment.validate(header.output_mmr_size, Some(bitmap), header.range_proof_root).is_ok())
}

/// The same for a segment of the output MMR. `bitmap_root` is the root of
/// the bitmap's accumulator as the node gave it with the segment: the
/// header commits to the two roots together, so a wrong one fails here.
pub fn output_segment_holds(segment: &Segment<OutputIdentifier>, header: &BlockHeader, bitmap: &Bitmap, bitmap_root: Hash) -> bool {
    segment_shape(segment, header.output_mmr_size)
        && output_proof_holds(segment, header, bitmap, bitmap_root)
}

fn output_proof_holds(segment: &Segment<OutputIdentifier>, header: &BlockHeader, bitmap: &Bitmap, bitmap_root: Hash) -> bool {
    checked(|| {
        segment
            .validate_with(header.output_mmr_size, Some(bitmap), header.output_root, header.output_mmr_size, bitmap_root, false)
            .is_ok()
    })
}

/// How many segments of the given height an MMR of `mmr_size` has.
pub fn segments_of_height(mmr_size: u64, height: u8) -> u64 {
    segments_for(mmr_size, height)
}

/// How many segments the rangeproof MMR has at `header`.
pub fn rangeproof_segments(header: &BlockHeader) -> u64 {
    segments_for(header.output_mmr_size, RANGEPROOF_SEGMENT_HEIGHT)
}

impl Collector {
    /// Collect the state at `header`, which must come from the verified
    /// header chain.
    pub fn new(header: BlockHeader) -> Collector {
        let bitmap_chunks = header.output_mmr_count().div_ceil(CHUNK_BITS);
        let bitmap_mmr_size = pmmr::insertion_to_pmmr_index(bitmap_chunks);
        Collector {
            bitmap_segments: segments_for(bitmap_mmr_size, BITMAP_SEGMENT_HEIGHT),
            output_height: SMALL_OUTPUT_HEIGHT,
            output_segments: segments_for(header.output_mmr_size, SMALL_OUTPUT_HEIGHT),
            bitmap_chunks,
            bitmap_mmr_size,
            header,
            accumulator: BitmapAccumulator::new(),
            chunks_taken: 0,
            next_bitmap: 0,
            claimed_output_root: None,
            bitmap: None,
            outputs: Builder::new(),
            next_output: 0,
            tail: ArchiveTail::default(),
            #[cfg(feature = "testkit")]
            output_assembly_failures: 0,
            unspent: Vec::new(),
            rangeproofs: None,
            kernels: None,
        }
    }

    /// The header the state is collected at.
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }

    /// How many segments the output MMR has, at the height it is
    /// collected in.
    pub fn output_segments(&self) -> u64 {
        self.output_segments
    }

    /// The height of the segments the output MMR is collected in.
    pub fn output_height(&self) -> u8 {
        self.output_height
    }

    /// Collect the output MMR in segments of another height, from
    /// [`SMALL_OUTPUT_HEIGHT`] to [`LARGE_OUTPUT_HEIGHT`]. Only before the
    /// first of its segments is taken: segments of two heights do not go
    /// together. False if it is too late for that or the height is not one
    /// of those.
    pub fn set_output_height(&mut self, height: u8) -> bool {
        if self.next_output != 0 || !(SMALL_OUTPUT_HEIGHT..=LARGE_OUTPUT_HEIGHT).contains(&height) {
            return false;
        }
        self.output_height = height;
        self.output_segments = segments_for(self.header.output_mmr_size, height);
        true
    }

    pub(crate) fn restart(&mut self) {
        let mut fresh = Self::new(self.header.clone());
        fresh.set_output_height(self.output_height);
        #[cfg(feature = "testkit")]
        {
            fresh.output_assembly_failures = self.output_assembly_failures;
        }
        *self = fresh;
    }

    #[cfg(feature = "testkit")]
    pub(crate) fn fail_output_assembly(&mut self, times: u8) {
        self.output_assembly_failures = times;
    }

    /// How many segments it takes in all, and how many have been taken.
    pub fn progress(&self) -> (u64, u64) {
        let total = self.bitmap_segments.saturating_add(self.output_segments).saturating_add(2);
        let done = self
            .next_bitmap
            .saturating_add(self.next_output)
            .saturating_add(u64::from(self.rangeproofs.is_some()))
            .saturating_add(u64::from(self.kernels.is_some()));
        (total, done)
    }

    fn tail_id(mmr_size: u64, height: u8) -> SegmentIdentifier {
        SegmentIdentifier {
            height,
            idx: segments_for(mmr_size, height).saturating_sub(1),
        }
    }

    /// The segment to ask for now.
    pub fn wanted(&self) -> Wanted {
        if self.bitmap.is_none() {
            return Wanted::Bitmap(SegmentIdentifier {
                height: BITMAP_SEGMENT_HEIGHT,
                idx: self.next_bitmap,
            });
        }
        if self.next_output < self.output_segments {
            return Wanted::Output(SegmentIdentifier {
                height: self.output_height,
                idx: self.next_output,
            });
        }
        if self.rangeproofs.is_none() {
            return Wanted::RangeproofTail(Self::tail_id(self.header.output_mmr_size, RANGEPROOF_SEGMENT_HEIGHT));
        }
        if self.kernels.is_none() {
            return Wanted::KernelTail(Self::tail_id(self.header.kernel_mmr_size, KERNEL_SEGMENT_HEIGHT));
        }
        Wanted::Nothing
    }

    /// Take the next segment of the bitmap MMR. `output_root` is what the
    /// sender says the root of the output MMR is; the header binds it.
    pub fn add_bitmap(&mut self, segment: Segment<BitmapChunk>, output_root: Hash) -> Result<(), Refused> {
        self.take_bitmap(segment, output_root).map(|_| ())
    }

    /// [`Collector::add_bitmap`], giving back the segment as it is worth
    /// keeping: with only the pieces that were read.
    pub(crate) fn take_bitmap(&mut self, segment: Segment<BitmapChunk>, output_root: Hash) -> Result<Segment<BitmapChunk>, Refused> {
        if self.wanted() != Wanted::Bitmap(segment.id()) {
            return Err(Refused::NotWanted);
        }
        let header = &self.header;
        let size = self.bitmap_mmr_size;
        if !segment_shape(&segment, size) || !checked(|| {
            segment
                .validate_with(size, None, header.output_root, header.output_mmr_size, output_root, true)
                .is_ok()
        }) {
            return Err(Refused::Invalid);
        }
        // the check of an MMR that is never pruned reads no hash and every
        // leaf of the segment's range - and nothing sent beyond that range
        let (first, last) = segment.segment_pos_range(size);
        let (id, _, _, chunk_pos, chunks, proof) = segment.parts();
        let read: Vec<usize> = chunk_pos
            .iter()
            .enumerate()
            .filter(|(_, pos)| (first..=last).contains(*pos) && pmmr::bintree_postorder_height(**pos) == 0)
            .map(|(index, _)| index)
            .collect();
        let (chunk_pos, chunks) = (pick(chunk_pos, &read), pick(chunks, &read));
        for chunk in &chunks {
            self.accumulator.append_chunk(chunk.clone()).map_err(|_| Refused::Invalid)?;
            self.chunks_taken = self.chunks_taken.saturating_add(1);
        }
        let kept = Segment::from_parts(id, Vec::new(), Vec::new(), chunk_pos, chunks, proof);
        self.claimed_output_root = Some(output_root);
        self.next_bitmap = self.next_bitmap.saturating_add(1);
        if self.next_bitmap == self.bitmap_segments {
            // complete: the accumulator's own root must give the header's
            // root together with the claimed output root
            let whole = (output_root, self.accumulator.root()).hash_with_index(self.header.output_mmr_size);
            let bitmap = self.accumulator.as_bitmap().ok();
            if self.chunks_taken != self.bitmap_chunks || whole != self.header.output_root || bitmap.is_none() {
                // every segment verified and the whole does not: start the
                // bitmap again rather than go on from something inconsistent
                self.accumulator = BitmapAccumulator::new();
                self.chunks_taken = 0;
                self.next_bitmap = 0;
                self.claimed_output_root = None;
                return Err(Refused::Invalid);
            }
            self.bitmap = bitmap;
        }
        Ok(kept)
    }

    /// Whether a segment of the output MMR passes the node's check against
    /// the header - whichever segment it is, in turn or ahead of its turn.
    /// False before the bitmap is complete: there is nothing to check
    /// against yet.
    pub fn verifies_output(&self, segment: &Segment<OutputIdentifier>) -> bool {
        let Some(bitmap) = &self.bitmap else {
            return false;
        };
        if segment.id().height != self.output_height || segment.id().idx >= self.output_segments {
            return false;
        }
        output_segment_holds(segment, &self.header, bitmap, self.accumulator.root())
    }

    /// Take the next segment of the output MMR.
    pub fn add_output(&mut self, segment: Segment<OutputIdentifier>) -> Result<(), Refused> {
        self.take_output(segment).map(|_| ())
    }

    pub(crate) fn take_output(&mut self, segment: Segment<OutputIdentifier>) -> Result<Segment<OutputIdentifier>, Refused> {
        self.collect_output(segment, false)
    }

    pub(crate) fn replay_output(&mut self, segment: Segment<OutputIdentifier>, parallel: bool) -> Result<(), Refused> {
        self.collect_output(segment, parallel).map(|_| ())
    }

    fn collect_output(&mut self, segment: Segment<OutputIdentifier>, parallel: bool) -> Result<Segment<OutputIdentifier>, Refused> {
        if self.wanted() != Wanted::Output(segment.id()) {
            return Err(Refused::NotWanted);
        }
        let Some(bitmap) = &self.bitmap else {
            return Err(Refused::NotWanted);
        };
        let header = &self.header;
        let mmr_size = header.output_mmr_size;
        if !segment_shape(&segment, mmr_size) {
            return Err(Refused::Invalid);
        }
        let bitmap_root = self.accumulator.root();
        let verify = || output_proof_holds(&segment, header, bitmap, bitmap_root);
        let (_, last) = segment.segment_pos_range(mmr_size);
        // No data from the speculative builder escapes before the independent
        // proof is checked. Both computations borrow exactly the same segment.
        let mut outputs = self.outputs.clone();
        let mut build = || feed(&mut outputs, &segment, Within { bitmap: Some(bitmap), segment_last: last, mmr_size });
        let taken = if parallel {
            std::thread::scope(|scope| {
                let worker = std::thread::Builder::new().name("output-proof".into()).spawn_scoped(scope, verify);
                let Ok(worker) = worker else {
                    return verify().then(&mut build);
                };
                let result = build();
                worker.join().unwrap_or_else(|_| verify()).then_some(result)
            })
        } else {
            verify().then(build)
        }.ok_or(Refused::Invalid)?.map_err(|_| Refused::Unreadable)?;
        let (id, hash_pos, hashes, leaf_pos, leaves, proof) = segment.parts();
        if hash_pos.len() != hashes.len() || leaf_pos.len() != leaves.len() {
            return Err(Refused::Unreadable);
        }
        // a leaf is read if it or its sibling is unspent; the unspent ones
        // are those the bitmap names
        let found: Vec<(u64, OutputIdentifier)> = taken
            .leaves
            .iter()
            .filter_map(|index| Some((*leaf_pos.get(*index)?, *leaves.get(*index)?)))
            .filter(|(pos, _)| u32::try_from(leaf_index(*pos)).is_ok_and(|index| bitmap.contains(index)))
            .collect();
        if self.next_output.checked_add(1) == Some(self.output_segments) {
            let complete = outputs.size() == header.output_mmr_size
                && Some(outputs.root()) == self.claimed_output_root
                && u64::try_from(self.unspent.len().saturating_add(found.len())).is_ok_and(|n| n == bitmap.cardinality());
            #[cfg(feature = "testkit")]
            let complete = {
                let injected = self.output_assembly_failures != 0;
                self.output_assembly_failures = self.output_assembly_failures.saturating_sub(1);
                complete && !injected
            };
            if !complete {
                return Err(Refused::OutputAssembly);
            }
        }
        // what is kept must pass the check by itself, or the file would
        // not be taken back
        // feed checked pair lengths and strict position order. Reuse the
        // original authenticated parts only for both identity selections.
        let unchanged = taken.is_identity(hash_pos.len(), leaf_pos.len());
        #[cfg(feature = "testkit")]
        RETAINED.with(|cell| {
            let (whole, slimmed) = cell.get();
            cell.set((
                whole.saturating_add(u64::from(unchanged)),
                slimmed.saturating_add(u64::from(!unchanged)),
            ));
        });
        let kept = if unchanged {
            Segment::from_parts(id, hash_pos, hashes, leaf_pos, leaves, proof)
        } else {
            let kept = slim(id, hash_pos, hashes, leaf_pos, leaves, proof, &taken);
            if !self.verifies_output(&kept) {
                return Err(Refused::Unreadable);
            }
            kept
        };
        self.outputs = outputs;
        self.unspent.extend(found);
        // Bounded independently of chain age. Include the segment straddling
        // the start of the window. Neither the journal nor PIBD format changes.
        let retained_segments = (TAIL_OUTPUTS >> self.output_height).saturating_add(1);
        if self.output_segments.saturating_sub(self.next_output) <= retained_segments {
            self.tail.outputs.push(kept.clone());
        }
        self.next_output = self.next_output.saturating_add(1);
        Ok(kept)
    }

    /// Take the last segment of the rangeproof MMR, for its peaks.
    pub fn add_rangeproof_tail(&mut self, segment: Segment<RangeProof>) -> Result<(), Refused> {
        self.take_rangeproof_tail(segment).map(|_| ())
    }

    pub(crate) fn take_rangeproof_tail(&mut self, segment: Segment<RangeProof>) -> Result<Segment<RangeProof>, Refused> {
        if self.wanted() != Wanted::RangeproofTail(segment.id()) {
            return Err(Refused::NotWanted);
        }
        let header = &self.header;
        let bitmap = self.bitmap.as_ref();
        if !segment_shape(&segment, header.output_mmr_size) || !checked(|| segment.validate(header.output_mmr_size, bitmap, header.range_proof_root).is_ok()) {
            return Err(Refused::Invalid);
        }
        let (peaks, kept) = tail(segment, header.output_mmr_size, bitmap, header.range_proof_root)?;
        self.rangeproofs = Some(peaks);
        self.tail.proof = Some(kept.clone());
        Ok(kept)
    }

    /// Take the last segment of the kernel MMR, for its peaks.
    pub fn add_kernel_tail(&mut self, segment: Segment<TxKernel>) -> Result<(), Refused> {
        self.take_kernel_tail(segment).map(|_| ())
    }

    pub(crate) fn take_kernel_tail(&mut self, segment: Segment<TxKernel>) -> Result<Segment<TxKernel>, Refused> {
        if self.wanted() != Wanted::KernelTail(segment.id()) {
            return Err(Refused::NotWanted);
        }
        let header = &self.header;
        if !segment_shape(&segment, header.kernel_mmr_size) || !checked(|| segment.validate(header.kernel_mmr_size, None, header.kernel_root).is_ok()) {
            return Err(Refused::Invalid);
        }
        let (peaks, kept) = tail(segment, header.kernel_mmr_size, None, header.kernel_root)?;
        self.kernels = Some(peaks);
        Ok(kept)
    }

    /// The collected state, once nothing more is wanted.
    pub fn finish(self) -> Option<State> {
        if self.wanted() != Wanted::Nothing {
            return None;
        }
        Some(State {
            header: self.header,
            bitmap: self.accumulator,
            unspent: self.unspent,
            outputs: self.outputs,
            rangeproofs: self.rangeproofs?,
            kernels: self.kernels?,
        })
    }
}

#[cfg(all(test, feature = "testkit"))]
#[test]
fn replay_checks_every_segment_before_advancing() -> crate::checked::TestResult {
    use crate::checked::Checked;
    let source = crate::testkit::Source::mine(236);
    let expected = source.collect();
    let segmenter = source.chain.segmenter().checked()?;
    for parallel in [false, true] {
        let mut collector = Collector::new(source.archive());
        let mut count = 0usize;
        while collector.wanted() != Wanted::Nothing {
            let Wanted::Output(id) = collector.wanted() else {
                source.serve(&mut collector).checked()?;
                continue;
            };
            let (segment, _) = segmenter.output_segment(id).checked()?;
            let (sid, hp, hashes, lp, mut leaves, proof) = segment.clone().parts();
            let old = collector.outputs.clone();
            let before = collector.unspent.len();
            // Change the actual data without changing any positions.
            for leaf in &mut leaves {
                let byte = leaf.commit.0.last_mut().checked()?;
                *byte ^= 1;
            }
            let damaged = Segment::from_parts(sid, hp, hashes, lp, leaves, proof);
            assert_eq!(collector.replay_output(damaged, parallel), Err(Refused::Invalid));
            assert_eq!(collector.outputs, old);
            assert_eq!(collector.unspent.len(), before);
            assert_eq!(collector.wanted(), Wanted::Output(id));
            collector.replay_output(segment, parallel).checked()?;
            count = count.saturating_add(1);
        }
        assert!(count >= 2);
        let got = collector.finish().checked()?;
        assert_eq!(got.unspent, expected.unspent);
        assert_eq!(got.bitmap.root(), expected.bitmap.root());
        assert_eq!(got.outputs, expected.outputs);
        assert_eq!(got.rangeproofs, expected.rangeproofs);
        assert_eq!(got.kernels, expected.kernels);
    }
    Ok(())
}
