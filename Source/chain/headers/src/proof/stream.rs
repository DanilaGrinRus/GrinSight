//! Build only the sampled paths, leaving the full header history on the network.
use super::{run_from, Answer, Proof, MAX_RUN};
use crate::{hash_bytes, sample, Net};
use grin_core::{
    core::{hash::Hash, merkle_proof::MerkleProof, pmmr, BlockHeader},
    ser::PMMRIndexHashable,
};
use std::{collections::BTreeMap, io};

/// One already verified header in the local genesis index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexedHeader {
    /// The block hash used in a header locator.
    pub hash: [u8; 32],
    /// The distinct MMR leaf digest, computed from the original header and its position.
    pub leaf: Hash,
    /// Total work at this header, including this header's contribution.
    pub total_work: u64,
}

impl IndexedHeader {
    fn read(header: &BlockHeader) -> Self {
        Self {
            hash: hash_bytes(header),
            leaf: header.hash_with_index(pmmr::insertion_to_pmmr_index(header.height)),
            total_work: header.total_difficulty().to_num(),
        }
    }

    /// Check a network header and its requested height against the verified index.
    pub fn matches(self, height: u64, header: &BlockHeader) -> bool {
        header.height == height
            && self.hash == hash_bytes(header)
            && self.total_work == header.total_difficulty().to_num()
            && self.leaf == header.hash_with_index(pmmr::insertion_to_pmmr_index(height))
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn check_cancelled(cancelled: &impl Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "GSHP1 build interrupted",
        ));
    }
    Ok(())
}

// A work node can be promoted without a new hash. Key the observed nodes by
// their exact leaf interval so all such levels refer to the same node.
type WorkRange = (u64, u64);
type WorkPaths = BTreeMap<WorkRange, Option<sample::Node>>;
type PlacePaths = BTreeMap<u64, Option<Hash>>;

struct WorkSubtree {
    range: WorkRange,
    node: sample::Node,
}

#[derive(Default)]
struct WorkTree {
    stack: Vec<WorkSubtree>,
    wanted: WorkPaths,
}

impl WorkTree {
    fn remember(&mut self, range: WorkRange, node: sample::Node) -> WorkSubtree {
        if let Some(hash) = self.wanted.get_mut(&range) {
            *hash = Some(node);
        }
        WorkSubtree { range, node }
    }

    fn join(&mut self, left: WorkSubtree, right: WorkSubtree) -> Option<WorkSubtree> {
        Some(self.remember(
            (left.range.0, right.range.1),
            sample::join(&left.node, &right.node)?,
        ))
    }

    fn add(&mut self, index: u64, leaf: sample::Leaf) -> Option<()> {
        let mut node = self.remember((index, index.checked_add(1)?), sample::leaf_node(&leaf));
        // Each trailing bit closes two complete subtrees of equal width.
        let mut bit = 1u64;
        while index & bit != 0 {
            let left = self.stack.pop()?;
            node = self.join(left, node)?;
            bit = bit.checked_mul(2)?;
        }
        self.stack.push(node);
        Some(())
    }

    fn finish(mut self) -> Option<(sample::Node, WorkPaths)> {
        // Lifting the shorter rightmost subtree before each join gives the
        // same shape as building whole levels and promoting an odd last node.
        let mut right = self.stack.pop()?;
        while let Some(left) = self.stack.pop() {
            right = self.join(left, right)?;
        }
        Some((right.node, self.wanted))
    }
}

#[derive(Default)]
struct HeaderTree {
    peaks: Vec<Hash>,
    wanted: PlacePaths,
}

fn bag(peaks: impl Iterator<Item = Hash>, size: u64) -> Option<Hash> {
    peaks.reduce(|right, left| (left, right).hash_with_index(size))
}

impl HeaderTree {
    fn remember(&mut self, pos: u64, hash: Hash) {
        if let Some(node) = self.wanted.get_mut(&pos) {
            *node = Some(hash);
        }
    }

    fn add(&mut self, height: u64, mut hash: Hash) -> Option<()> {
        let mut pos = pmmr::insertion_to_pmmr_index(height);
        self.remember(pos, hash);
        let mut bit = 1u64;
        while height & bit != 0 {
            let left = self.peaks.pop()?;
            pos = pos.checked_add(1)?;
            hash = (left, hash).hash_with_index(pos);
            self.remember(pos, hash);
            bit = bit.checked_mul(2)?;
        }
        self.peaks.push(hash);
        Some(())
    }

    fn root(&self, size: u64) -> Option<Hash> {
        bag(self.peaks.iter().rev().copied(), size)
    }

    fn place(&self, height: u64, size: u64, peaks: &[u64]) -> Option<MerkleProof> {
        let pos = pmmr::insertion_to_pmmr_index(height);
        let branch = pmmr::family_branch(pos, size);
        let mut path: Vec<_> = branch
            .iter()
            .map(|(_, sibling)| self.wanted.get(sibling).copied().flatten())
            .collect::<Option<_>>()?;
        let peak = branch.last().map_or(pos, |(parent, _)| *parent);
        let index = peaks.iter().position(|p| *p == peak)?;
        path.extend(bag(
            self.peaks.iter().skip(index.checked_add(1)?).rev().copied(),
            size,
        ));
        path.extend(self.peaks.get(..index)?.iter().rev().copied());
        Some(MerkleProof {
            mmr_size: size,
            path,
        })
    }
}

fn work_path(mut index: u64, leaves: u64) -> Option<Vec<WorkRange>> {
    let (mut width, mut span) = (leaves, 1u64);
    let mut ranges = Vec::new();
    while width > 1 {
        let sibling = index ^ 1;
        if sibling < width {
            let start = sibling.checked_mul(span)?;
            ranges.push((start, start.checked_add(span)?.min(leaves)));
        }
        width = width.div_ceil(2);
        index /= 2;
        span = span.checked_mul(2)?;
    }
    Some(ranges)
}

fn find_height(
    target_work: u64,
    mut end: u64,
    read: &mut impl FnMut(u64) -> io::Result<IndexedHeader>,
) -> io::Result<u64> {
    let mut begin = 1u64;
    let limit = end;
    while begin < end {
        let middle = begin.midpoint(end);
        if read(middle)?.total_work > target_work {
            end = middle;
        } else {
            begin = middle.saturating_add(1);
        }
    }
    if begin >= limit {
        return Err(invalid("sample falls outside the verified work index"));
    }
    Ok(begin)
}

fn scan(
    height: u64,
    work_paths: WorkPaths,
    place_paths: PlacePaths,
    read: &mut impl FnMut(u64) -> io::Result<IndexedHeader>,
    cancelled: &impl Fn() -> bool,
) -> io::Result<(sample::Root, WorkPaths, HeaderTree)> {
    let mut works = WorkTree {
        wanted: work_paths,
        ..WorkTree::default()
    };
    let mut headers = HeaderTree {
        wanted: place_paths,
        ..HeaderTree::default()
    };
    let mut total = 0u64;
    for h in 0..height {
        if h.is_multiple_of(4096) {
            check_cancelled(cancelled)?;
        }
        let row = read(h)?;
        headers
            .add(h, row.leaf)
            .ok_or_else(|| invalid("invalid header tree shape"))?;
        if let Some(index) = h.checked_sub(1) {
            let work = row
                .total_work
                .checked_sub(total)
                .filter(|d| *d > 0)
                .ok_or_else(|| invalid("work did not grow in the verified index"))?;
            works
                .add(
                    index,
                    sample::Leaf {
                        height: h,
                        hash: row.hash,
                        work,
                    },
                )
                .ok_or_else(|| invalid("invalid work tree shape"))?;
        }
        total = row.total_work;
    }
    let (top, paths) = works
        .finish()
        .ok_or_else(|| invalid("empty or invalid work tree"))?;
    let leaves = height
        .checked_sub(1)
        .ok_or_else(|| invalid("no leaves in work tree"))?;
    Ok((sample::Root { top, leaves }, paths, headers))
}

fn checked_run(
    height: u64,
    read: &mut impl FnMut(u64) -> io::Result<IndexedHeader>,
    read_run: &mut impl FnMut(u64, u64) -> io::Result<Vec<BlockHeader>>,
) -> io::Result<Vec<BlockHeader>> {
    let start = run_from(height);
    let run = read_run(start, height)?;
    let requested = (start..=height).count();
    if requested > MAX_RUN || run.len() != requested {
        return Err(invalid("historical header response is incomplete"));
    }
    for (h, head) in (start..=height).zip(&run) {
        if !read(h)?.matches(h, head) {
            return Err(invalid(
                "historical header does not match the verified index",
            ));
        }
    }
    Ok(run)
}

fn check_dimensions(height: u64, points: u32) -> io::Result<()> {
    if height < 3
        || points == 0
        || points > sample::MAX_POINTS
        || usize::try_from(height.saturating_sub(1)).map_or(true, |n| n > sample::MAX_LEAVES)
    {
        return Err(invalid("invalid indexed proof dimensions"));
    }
    Ok(())
}

struct Prefix {
    genesis_work: u64,
    work: sample::Root,
    headers: HeaderTree,
    net: Net,
    points: u32,
}

pub(super) fn build_offline(
    header_at: &dyn Fn(u64) -> Option<BlockHeader>,
    height: u64,
    net: Net,
    points: u32,
) -> io::Result<Proof> {
    check_dimensions(height, points)?;
    net.enter();
    let missing = || invalid("missing or discontinuous header history");
    let read_header = |at| header_at(at).filter(|h| h.height == at).ok_or_else(missing);
    let mut previous = None::<(BlockHeader, IndexedHeader)>;
    let mut genesis_work = 0;
    // Offline dump readers may build their offsets lazily. Request the
    // prefix and only then the point, in the same order as the reference.
    let (work, _, headers) = scan(
        height,
        WorkPaths::new(),
        PlacePaths::new(),
        &mut |at| {
            let header = read_header(at)?;
            if previous
                .as_ref()
                .is_some_and(|(_, before)| header.prev_hash.as_bytes() != before.hash)
            {
                return Err(missing());
            }
            let row = IndexedHeader::read(&header);
            if at == 0 {
                genesis_work = row.total_work;
            }
            previous = Some((header, row));
            Ok(row)
        },
        &|| false,
    )?;
    let (last, last_index) = previous.ok_or_else(missing)?;
    let point = read_header(height)?;
    if point.prev_hash.as_bytes() != last_index.hash {
        return Err(missing());
    }
    finish_proof(
        &point,
        &last,
        Prefix {
            genesis_work,
            work,
            headers,
            net,
            points,
        },
        |at| read_header(at).map(|header| IndexedHeader::read(&header)),
        |from, to| (from..=to).map(read_header).collect(),
        || false,
    )
}

/// Build the unchanged GSHP1 proof from an index written by the genesis verifier.
///
/// `leaf_at` must provide all verified heights from zero through the point.
/// There are two sequential scans of its prefix and random reads for locating
/// work samples. `read_run` must return exactly the inclusive range it is
/// given, in ascending order. Repeated samples share a range read. No approval
/// of the proof is implied here. The caller verifies the serialized pair before
/// publishing it.
pub fn build_indexed(
    point: &BlockHeader,
    last: &BlockHeader,
    net: Net,
    points: u32,
    mut leaf_at: impl FnMut(u64) -> io::Result<IndexedHeader>,
    read_run: impl FnMut(u64, u64) -> io::Result<Vec<BlockHeader>>,
    cancelled: impl Fn() -> bool,
) -> io::Result<Proof> {
    net.enter();
    check_cancelled(&cancelled)?;
    let height = point.height;
    check_dimensions(height, points)?;
    let historical_leaves = height.saturating_sub(1);
    let genesis = leaf_at(0)?;
    if genesis.hash != net.genesis_hash()
        || genesis.total_work != super::first_work(net)
        || !leaf_at(height)?.matches(height, point)
        || !leaf_at(historical_leaves)?.matches(historical_leaves, last)
        || point.prev_hash.as_bytes() != hash_bytes(last)
    {
        return Err(invalid("proof endpoints do not match the verified index"));
    }

    let (work, _, headers) = scan(
        height,
        WorkPaths::new(),
        PlacePaths::new(),
        &mut leaf_at,
        &cancelled,
    )?;
    finish_proof(
        point,
        last,
        Prefix {
            genesis_work: genesis.total_work,
            work,
            headers,
            net,
            points,
        },
        leaf_at,
        read_run,
        cancelled,
    )
}

fn finish_proof(
    point: &BlockHeader,
    last: &BlockHeader,
    prefix: Prefix,
    mut leaf_at: impl FnMut(u64) -> io::Result<IndexedHeader>,
    mut read_run: impl FnMut(u64, u64) -> io::Result<Vec<BlockHeader>>,
    cancelled: impl Fn() -> bool,
) -> io::Result<Proof> {
    let height = point.height;
    let historical_leaves = height.saturating_sub(1);
    let size = pmmr::insertion_to_pmmr_index(height);
    let root = prefix.work;
    if prefix.headers.root(size) != Some(point.prev_root) {
        return Err(invalid(
            "header index does not give the point's previous MMR root",
        ));
    }
    let seed = sample::seed(
        prefix.net.tag(),
        &hash_bytes(point),
        0,
        &root,
        prefix.points,
    );
    let mut samples = Vec::new();
    let mut work_paths = WorkPaths::new();
    let mut place_paths = PlacePaths::new();
    for number in 0..prefix.points {
        let target = sample::draw(&seed, number, root.top.sum)
            .and_then(|work| work.checked_add(prefix.genesis_work))
            .ok_or_else(|| invalid("invalid work sample"))?;
        let sample_height = find_height(target, height, &mut leaf_at)?;
        let index = sample_height
            .checked_sub(1)
            .ok_or_else(|| invalid("work sample at genesis"))?;
        let ranges = work_path(index, root.leaves).ok_or_else(|| invalid("invalid work path"))?;
        work_paths.extend(ranges.iter().copied().map(|range| (range, None)));
        samples.push((sample_height, index, ranges));
    }
    for h in samples
        .iter()
        .map(|(height, _, _)| *height)
        .chain([historical_leaves])
    {
        let pos = pmmr::insertion_to_pmmr_index(h);
        place_paths.extend(
            pmmr::family_branch(pos, size)
                .into_iter()
                .map(|(_, sibling)| (sibling, None)),
        );
    }
    let (repeated, work_paths, header_tree) =
        scan(height, work_paths, place_paths, &mut leaf_at, &cancelled)?;
    if repeated != root || header_tree.root(size) != Some(point.prev_root) {
        return Err(invalid("verified index changed during export"));
    }
    let peaks = pmmr::peaks(size);
    let last_place = header_tree
        .place(historical_leaves, size, &peaks)
        .ok_or_else(|| invalid("missing last leaf path in header index"))?;

    let mut first_answers = BTreeMap::<u64, usize>::new();
    let mut answers = Vec::<Answer>::with_capacity(samples.len());
    for (height, index, ranges) in samples {
        check_cancelled(&cancelled)?;
        let beside = ranges
            .iter()
            .map(|range| work_paths.get(range).copied().flatten())
            .collect::<Option<_>>()
            .ok_or_else(|| invalid("missing sibling in work index"))?;
        let run = match first_answers.entry(height) {
            std::collections::btree_map::Entry::Occupied(found) => answers
                .get(*found.get())
                .ok_or_else(|| invalid("missing earlier answer"))?
                .run
                .clone(),
            std::collections::btree_map::Entry::Vacant(first) => {
                first.insert(answers.len());
                checked_run(height, &mut leaf_at, &mut read_run)?
            }
        };
        let place = header_tree
            .place(height, size, &peaks)
            .ok_or_else(|| invalid("missing sampled leaf path in header index"))?;
        answers.push(Answer {
            index,
            path: sample::Path { beside },
            run,
            place,
        });
    }
    Ok(Proof {
        point: point.clone(),
        last: last.clone(),
        last_place,
        root,
        answers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), io::Error>;

    fn check<T>(value: Option<T>) -> io::Result<T> {
        value.ok_or_else(|| invalid("missing test value"))
    }

    fn fixtures() -> io::Result<Vec<BlockHeader>> {
        Net::Main.enter();
        let mut serialized =
            include_bytes!("../../tests/mainnet/first-4100-headers.bin").as_slice();
        let mut headers = Vec::new();
        while !serialized.is_empty() {
            let size = usize::from(u16::from_be_bytes(*check(serialized.first_chunk::<2>())?));
            let (raw, suffix) = check(check(serialized.get(2..))?.split_at_checked(size))?;
            headers.push(check(crate::read_header(raw))?);
            serialized = suffix;
        }
        Ok(headers)
    }

    #[test]
    fn verifier_propagates_each_prefix_refusal() -> TestResult {
        use crate::proof::{self, Refused, Why};

        let headers = fixtures()?;
        let at = |h| headers.get(usize::try_from(h).ok()?).cloned();
        let points = 16;
        let proof = check(proof::build(&at, 65, Net::Main, points))?;
        assert!(proof::check(&proof, Net::Main, points).is_ok());

        // Exercise the public verifier with the same honest proof throughout.
        // A test-only refusal after the real comparison must reach its caller.
        let refusals = std::iter::once(Refused::LastRoot)
            .chain((0..points).map(|number| Refused::Sample(number, Why::Root)));
        for refusal in refusals {
            proof::PREFIX_REFUSAL.set(Some(refusal));
            let result = proof::check(&proof, Net::Main, points);
            proof::PREFIX_REFUSAL.set(None);
            assert_eq!(result, Err(refusal));
        }
        Ok(())
    }

    fn real_index(headers: &[BlockHeader], height: u64) -> io::Result<IndexedHeader> {
        let header = check(headers.get(usize::try_from(height).map_err(io::Error::other)?))?;
        Ok(IndexedHeader {
            hash: hash_bytes(header),
            total_work: header.total_difficulty().to_num(),
            leaf: header.hash_with_index(pmmr::insertion_to_pmmr_index(height)),
        })
    }

    fn real_run(headers: &[BlockHeader], low: u64, high: u64) -> io::Result<Vec<BlockHeader>> {
        let low = usize::try_from(low).map_err(io::Error::other)?;
        let high = usize::try_from(high).map_err(io::Error::other)?;
        Ok(check(headers.get(low..=high))?.to_vec())
    }

    #[test]
    fn streamed_gshp1_is_byte_identical_on_real_pre_fork_history() -> TestResult {
        let headers = fixtures()?;
        let all = |h| headers.get(usize::try_from(h).ok()?).cloned();
        for height in [3, 5, 63, 64, 65, 1023, 1024, 1025, 4000u64] {
            let point = check(all(height))?;
            let last = check(all(height.saturating_sub(1)))?;
            let points = if height == 4000 {
                super::super::POINTS
            } else {
                16
            };
            let old = check(super::super::build_reference(
                &all,
                height,
                Net::Main,
                points,
            ))?;
            let mut asked = std::collections::BTreeSet::new();
            let new = build_indexed(
                &point,
                &last,
                Net::Main,
                points,
                |h| real_index(&headers, h),
                |low, high| {
                    assert_eq!(low, run_from(high), "fetch only the GSHP1 run");
                    assert!(
                        asked.insert((low, high)),
                        "only one read for a repeated sample"
                    );
                    real_run(&headers, low, high)
                },
                || false,
            )?;
            assert_eq!(
                check(super::super::write(&new, Net::Main))?,
                check(super::super::write(&old, Net::Main))?,
                "height {height}"
            );
        }
        Ok(())
    }

    #[test]
    fn an_offline_source_can_index_its_dump_lazily_in_height_order() -> TestResult {
        use std::cell::Cell;

        let headers = fixtures()?;
        let at = Cell::new(0u64);
        let read = |height: u64| {
            // An offset has only been recorded for a header already read.
            if height > at.get() {
                return None;
            }
            if height == at.get() {
                at.set(height.checked_add(1)?);
            }
            headers.get(usize::try_from(height).ok()?).cloned()
        };
        let proof = check(super::super::build(&read, 65, Net::Main, 16))?;
        assert_eq!(at.get(), 66);
        assert_eq!(proof.point.height, 65);
        Ok(())
    }

    // Compare pair-and-promote with binary carry and right-fold, including each
    // promoted shape for 1..=64 and both borders of larger shapes.
    #[test]
    fn streamed_work_matches_all_levels_and_sample_paths() -> TestResult {
        let leaves: Vec<_> = (0..200_000u64)
            .map(|i| sample::Leaf {
                height: i.saturating_add(1),
                hash: [u8::try_from(i % 23).unwrap_or_default(); 32],
                work: i
                    .saturating_mul(7)
                    .checked_rem(101)
                    .unwrap_or_default()
                    .saturating_add(1),
            })
            .collect();
        for n in (1..=64).chain([1023, 1024, 1025, 65535, 65536, 65537, 200_000]) {
            let slice = check(leaves.get(..n))?;
            let expected = check(sample::Tree::build(slice))?;
            let count = u64::try_from(n).map_err(io::Error::other)?;
            let steps = (count / 64).max(1);
            let samples: Vec<_> = (0..count)
                .step_by(usize::try_from(steps).map_err(io::Error::other)?)
                .chain(count.checked_sub(1))
                .map(|index| Ok((index, check(work_path(index, count))?)))
                .collect::<io::Result<_>>()?;
            let wanted = samples
                .iter()
                .flat_map(|(_, ranges)| ranges.iter().copied())
                .map(|r| (r, None))
                .collect();
            let mut streamed = WorkTree {
                wanted,
                ..WorkTree::default()
            };
            for (index, leaf) in slice.iter().enumerate() {
                check(streamed.add(u64::try_from(index).map_err(io::Error::other)?, *leaf))?;
            }
            let (top, observed) = check(streamed.finish())?;
            assert_eq!(check(expected.root())?, sample::Root { top, leaves: count });
            for (index, ranges) in samples {
                let beside = check(
                    ranges
                        .into_iter()
                        .map(|range| observed.get(&range).copied().flatten())
                        .collect::<Option<Vec<_>>>(),
                )?;
                let position = usize::try_from(index).map_err(io::Error::other)?;
                assert_eq!(
                    check(expected.path(position))?,
                    sample::Path { beside },
                    "leaf {index}/{n}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_wrong_header_or_work_range_is_rejected_and_cancellation_keeps_its_kind() -> TestResult {
        let headers = fixtures()?;
        let point = check(headers.get(65))?;
        let last = check(headers.get(64))?;
        let refused = build_indexed(
            point,
            last,
            Net::Main,
            16,
            |h| real_index(&headers, h),
            |low, high| {
                let mut run = real_run(&headers, low, high)?;
                let header = check(run.last_mut())?;
                // This field is not in Header::hash() and the exact index
                // match must still fail before this run is used.
                header.pow.total_difficulty = grin_core::pow::Difficulty::from_num(1);
                Ok(run)
            },
            || false,
        )
        .err();
        assert_eq!(check(refused)?.kind(), io::ErrorKind::InvalidData);
        let interrupted = build_indexed(
            point,
            last,
            Net::Main,
            16,
            |_| Err(io::ErrorKind::NotFound.into()),
            |_, _| Err(io::ErrorKind::NotFound.into()),
            || true,
        )
        .err();
        assert_eq!(check(interrupted)?.kind(), io::ErrorKind::Interrupted);
        Ok(())
    }
}
