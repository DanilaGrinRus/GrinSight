//! Repair only the gap where the last M6 leaf cuts a *spent* PIBD
//! subtree. The two prunable trees need not have the same shape.
//! All coordinates below are zero-based leaf numbers, except PMMR tops.
use super::*;

#[cfg(test)]
mod tests;

const MAX_LEAVES: u64 = 1 << 27; // M6 bitmap, 16 MiB
type Checked<T> = Result<T, &'static str>;
type Resume = (Builder, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Parent {
    left: u64,
    right: u64,
    hash: Hash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::node) struct Cut {
    n: u64,
    output: Option<Parent>,
    proof: Option<Parent>,
}

impl Cut {
    pub(in crate::node) fn coords(self) -> [u64; 5] {
        let span = |p: Option<Parent>| p.map_or((self.n, self.n), |p| (p.left, p.right));
        let (lo, so) = span(self.output);
        let (lp, sp) = span(self.proof);
        [self.n, lo, so, lp, sp]
    }

    pub(in crate::node) fn needed(self) -> bool {
        self.output.is_some() || self.proof.is_some()
    }

    // Consume a reply only against a cut obtained anew from the authenticated
    // segments. Neither original frontier is ever modified on a failed check.
    pub(super) fn apply(
        self,
        trees: (&Builder, &Builder),
        links: Option<&(Vec<Hash>, Vec<Hash>)>,
    ) -> Checked<(Resume, Resume)> {
        let (o, p) = match links {
            None if self.needed() => return Err("m6_boundary_needed"),
            None => (&[][..], &[][..]),
            Some((o, p)) => (o.as_slice(), p.as_slice()),
        };
        Ok((
            close(trees.0, self.n, self.output, o)?,
            close(trees.1, self.n, self.proof, p)?,
        ))
    }
}

fn pos(i: u64) -> u64 {
    // Caller has bounded every leaf coordinate by MAX_LEAVES.
    pmmr::insertion_to_pmmr_index(i)
}

fn top(left: u64, width: u64) -> Checked<u64> {
    if !width.is_power_of_two()
        || !left.is_multiple_of(width)
        || left.checked_add(width).is_none_or(|s| s > MAX_LEAVES)
    {
        return Err("m6_boundary_alignment");
    }
    width
        .checked_mul(2)
        .and_then(|w| w.checked_sub(2))
        .and_then(|d| pos(left).checked_add(d))
        .filter(|p| *p < MAX_SIZE)
        .ok_or("m6_boundary_size")
}

fn empty(live: &Bitmap, left: u64, right: u64) -> Checked<bool> {
    let index = |x| u32::try_from(x).map_err(|_| "m6_boundary_size");
    Ok(live.range_cardinality(index(left)?..index(right)?) == 0)
}

// Grin may carry redundant hashes. A fully spent subtree hash contributes
// to Segment::root only at a peak or where a nonempty sibling is merged.
// A fully pruned segment may instead carry its first unpruned ancestor.
fn committed(last: u64, root: u64, live: &Bitmap) -> Checked<bool> {
    let (parent, sibling) = pmmr::family(root);
    if parent > last {
        return Ok(true);
    }
    let left = pmmr::pmmr_leaf_to_insertion_index(pmmr::bintree_leftmost(sibling))
        .ok_or("m6_boundary_position")?;
    let right = pmmr::pmmr_leaf_to_insertion_index(pmmr::bintree_rightmost(sibling))
        .and_then(|i| i.checked_add(1))
        .ok_or("m6_boundary_position")?;
    Ok(!empty(live, left, right)?)
}

// Prefer an already available finer partition. Its hashes and leaves are
// still subject to the full append and both archive root checks in extend.
fn available<T>(parts: &Pieces<'_, T>, mut i: u64, stop: u64, live: &Bitmap) -> Checked<bool> {
    while i < stop {
        let width = if parts.leaves.contains_key(&pos(i)) {
            1
        } else if let Ok((p, _, _)) = parts.subtree(i, stop, live) {
            width(p)?
        } else {
            return Ok(false);
        };
        i = i.checked_add(width).ok_or("m6_boundary_size")?;
    }
    Ok(i == stop)
}

fn width(root: u64) -> Checked<u64> {
    let h = u32::try_from(pmmr::bintree_postorder_height(root)).map_err(|_| "m6_boundary_size")?;
    1u64.checked_shl(h).ok_or("m6_boundary_size")
}

// If both children are still in the segment, bind them to the committed
// hash before using the smaller cut. A standalone intermediate hash is
// insufficient, even when its enclosing segment validated.
fn narrow<T>(n: u64, mut p: Parent, segments: &[Segment<T>]) -> Checked<Parent> {
    loop {
        let span = p.right.checked_sub(p.left).ok_or("m6_boundary_size")?;
        let mid = p.left.checked_add(span >> 1).ok_or("m6_boundary_size")?;
        if n == mid {
            return Ok(p);
        }
        let o = top(p.left, span >> 1)?;
        let q = top(mid, span >> 1)?;
        let mut children = (None, None);
        for seg in segments {
            for (id, hash) in seg.hash_iter() {
                if id == o {
                    children.0 = Some(hash);
                } else if id == q {
                    children.1 = Some(hash);
                }
            }
        }
        let (Some(left), Some(right)) = children else {
            return Ok(p);
        };
        if (left, right).hash_with_index(top(p.left, span)?) != p.hash {
            return Ok(p);
        }
        p = if n < mid {
            Parent {
                left: p.left,
                right: mid,
                hash: left,
            }
        } else {
            Parent {
                left: mid,
                right: p.right,
                hash: right,
            }
        };
    }
}

fn crossing<T>(
    n: u64,
    end: u64,
    live: &Bitmap,
    parts: &Pieces<'_, T>,
    segments: &[Segment<T>],
) -> Checked<Option<Parent>> {
    if n == end {
        return Ok(None);
    }
    let mut selected: Option<Parent> = None;
    let size = pos(end);
    for seg in segments {
        let (_, last) = seg.segment_pos_range(size);
        for (p, hash) in seg.hash_iter() {
            if p < pos(n) || p >= size || pmmr::bintree_leftmost(p) >= pos(n) {
                continue;
            }
            let left = pmmr::pmmr_leaf_to_insertion_index(pmmr::bintree_leftmost(p))
                .ok_or("m6_boundary_position")?;
            let w = width(p)?;
            let right = left.checked_add(w).ok_or("m6_boundary_size")?;
            if !(left < n && n < right && right <= end) || top(left, w)? != p {
                return Err("m6_boundary_position");
            }
            // A carried, but unused, ancestor can span live leaves. It is
            // never a substitute for the ordinary leaf checks.
            if !empty(live, left, right)? || !committed(last, p, live)? {
                continue;
            }
            let candidate = Parent { left, right, hash };
            if let Some(prev) = selected {
                if prev.left == left && prev.right == right && prev.hash != hash {
                    return Err("m6_conflicting_subtree");
                }
                if (prev.right, prev.left) <= (right, left) {
                    continue;
                }
            }
            selected = Some(candidate);
        }
    }
    if let Some(p) = selected {
        if available(parts, n, p.right, live)? {
            return Ok(None);
        }
        return narrow(n, p, segments).map(Some);
    }
    Ok(selected)
}

// The segments have already passed Pieces::collect, including validation
// against the header, bitmap, exact segment identifiers and ordering.
pub(super) fn inspect(
    n: u64,
    end: u64,
    live: &Bitmap,
    outputs: (&Pieces<'_, OutputIdentifier>, &[Segment<OutputIdentifier>]),
    proofs: (&Pieces<'_, RangeProof>, &[Segment<RangeProof>]),
) -> Checked<Cut> {
    if n > end || end > MAX_LEAVES {
        return Err("m6_boundary_size");
    }
    Ok(Cut {
        n,
        output: crossing(n, end, live, outputs.0, outputs.1)?,
        proof: crossing(n, end, live, proofs.0, proofs.1)?,
    })
}

fn close(initial: &Builder, n: u64, parent: Option<Parent>, hashes: &[Hash]) -> Checked<Resume> {
    if n > MAX_LEAVES || initial.size() != pos(n) {
        return Err("m6_boundary_size");
    }
    let Some(parent) = parent else {
        return if hashes.is_empty() {
            Ok((initial.clone(), n))
        } else {
            Err("m6_boundary_extra")
        };
    };
    let Parent { left, right, hash } = parent;
    if !(left < n && n < right && right <= MAX_LEAVES) {
        return Err("m6_boundary_position");
    }
    let root = top(left, right.checked_sub(left).ok_or("m6_boundary_size")?)?;
    let mut check = Builder::starting_at(pos(left));
    for &(p, h) in initial.peaks().iter().filter(|(p, _)| *p >= pos(left)) {
        check.push_subtree(p, h).map_err(|_| "m6_boundary_peaks")?;
    }
    if check.size() != pos(n) {
        return Err("m6_boundary_peaks");
    }
    let mut all = initial.clone();
    let mut i = n;
    for &h in hashes {
        if i >= right || check.size() != pos(i) || all.size() != pos(i) {
            return Err("m6_boundary_extra");
        }
        let w = 1u64
            .checked_shl(i.trailing_zeros())
            .ok_or("m6_boundary_size")?;
        let p = top(i, w)?;
        i = i
            .checked_add(w)
            .filter(|j| *j <= right)
            .ok_or("m6_boundary_size")?;
        for b in [&mut check, &mut all] {
            b.push_subtree(p, h).map_err(|_| "m6_boundary_position")?;
        }
    }
    if i != right || all.size() != pos(right) || check.peaks() != [(root, hash)] {
        return Err("m6_boundary_parent");
    }
    Ok((all, right))
}

// Called only when the first attempt encountered a real gap. Repeat the
// segment checks here rather than exporting a request based on raw hashes.
pub(in crate::node) fn plan(
    candidate: &Candidate,
    r: &BlockHeader,
    state: &State,
    outputs: &[Segment<OutputIdentifier>],
    proofs: &[Segment<RangeProof>],
) -> Checked<Cut> {
    candidate.check_header(Net::Main, r)?;
    let a = &state.header;
    let n = candidate.outputs().outputs().leaves();
    let end = a.output_mmr_count();
    if r.height >= a.height || n > end || end > MAX_LEAVES || pos(end) != a.output_mmr_size {
        return Err("m6_boundary_size");
    }
    let live = state.bitmap.as_bitmap().map_err(|_| "m6_archive_bitmap")?;
    let out = Pieces::collect(
        outputs,
        n,
        end,
        SMALL_OUTPUT_HEIGHT..=LARGE_OUTPUT_HEIGHT,
        |s| output_segment_holds(s, a, &live, state.bitmap.root()),
    )?;
    let proof = Pieces::collect(proofs, n, end, 11..=12, |s| {
        s.leaf_iter()
            .all(|(_, rp)| rp.plen == SINGLE_BULLET_PROOF_SIZE)
            && rangeproof_segment_holds(s, a, &live)
    })?;
    inspect(n, end, &live, (&out, outputs), (&proof, proofs))
}
