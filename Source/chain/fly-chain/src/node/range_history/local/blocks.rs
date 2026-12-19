//! Reconstruct the right-hand fragments of a pruned PMMR node from ordinary
//! GetBlock responses. These are candidate hashes only. The caller must check
//! the pruned parents, the complete peaks at A and the selected generation.
//! Neither the blocks nor the fragments are fed to the chain's body queue.

use super::full_header;
use fly_chain_state::mmr::{Builder, MAX_SIZE};
use grin_core::{
    core::{
        hash::{Hash, Hashed},
        pmmr::insertion_to_pmmr_index as pos,
        Block, BlockHeader,
    },
    ser::{serialize, PMMRIndexHashable, ProtocolVersion},
};
use grin_util::secp::constants::SINGLE_BULLET_PROOF_SIZE;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(in crate::node::range_history) fn from_history(
    r: &BlockHeader,
    a: &BlockHeader,
    [n, left_out, end_out, left_proof, end_proof]: [u64; 5],
    blocks: &[Block],
) -> (Vec<Hash>, Vec<Hash>) {
    assert_eq!(n, r.output_mmr_count());
    let mut work = ArchiveBlocks::new(
        r,
        a,
        (left_out, end_out),
        (left_proof, end_proof),
        |height| {
            blocks
                .iter()
                .find(|b| b.header.height == height)
                .map(|b| b.header.clone())
        },
    )
    .unwrap();
    for block in blocks {
        work.push(block).unwrap();
    }
    work.finish().unwrap()
}

const MAX_LEAVES: u64 = 1 << 27;
const MAX_BLOCKS: usize = 256;
const MAX_BYTES: u64 = 32 << 20;
// Reserve at least Grin's maximum Mainnet block frame before each request.
// The wire decoder enforces the actual limit for the negotiated protocol.
const BLOCK_RESERVE: u64 = 6 << 20;
const MAX_TIME: Duration = Duration::from_secs(120);
type Result<T> = std::result::Result<T, &'static str>;

// Avoid making a second copy of every proof just to account for block bytes.
#[derive(Default)]
struct Size(u64);
impl std::io::Write for Size {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A single aligned subtree at a time, starting at N. The number of peaks
/// carried between steps is logarithmic. No proofs or blocks are retained.
#[derive(Clone)]
struct Fragments {
    end: u64,
    first: u64,
    tree: Builder,
    hashes: Vec<Hash>,
}

impl Fragments {
    fn new(n: u64, (left, end): (u64, u64), limit: u64) -> Result<Self> {
        if (left, end) != (n, n) {
            let width = end.checked_sub(left).ok_or("m6_block_span")?;
            if !(left < n
                && n < end
                && end <= limit
                && width.is_power_of_two()
                && left.is_multiple_of(width))
            {
                return Err("m6_block_span");
            }
        }
        Ok(Self {
            end,
            first: n,
            tree: Builder::starting_at(pos(n)),
            hashes: Vec::new(),
        })
    }

    fn add(&mut self, i: u64, value: &dyn PMMRIndexHashable) -> Result<()> {
        if i >= self.end {
            return Ok(());
        }
        let width = 1u64
            .checked_shl(self.first.trailing_zeros())
            .ok_or("m6_block_span")?;
        let next = self
            .first
            .checked_add(width)
            .filter(|s| *s <= self.end)
            .ok_or("m6_block_span")?;
        if self.tree.push_leaf(value) != Ok(pos(i)) {
            return Err("m6_block_leaf");
        }
        if i.checked_add(1) == Some(next) {
            let [(top, hash)] = self.tree.peaks() else {
                return Err("m6_block_peaks");
            };
            let offset = width
                .checked_mul(2)
                .and_then(|x| x.checked_sub(2))
                .ok_or("m6_block_span")?;
            if pos(self.first).checked_add(offset) != Some(*top) {
                return Err("m6_block_position");
            }
            self.hashes.push(*hash);
            self.first = next;
            // pos(next) includes ancestors closed by peaks left of this
            // subtree. Only the authenticated frontier knows those peaks.
            self.tree = Builder::starting_at(pos(next));
        }
        Ok(())
    }
}

struct Expected {
    height: u64,
    hash: Hash,
    full: [u8; 32],
    outputs: u64,
    kernels: u64,
}

/// Archive requests are sequential and bounded. The peer ticket and the
/// selected branch are checked by the owner immediately before delivery.
pub(super) struct ArchiveBlocks {
    todo: VecDeque<Expected>,
    index: u64,
    outputs: Fragments,
    proofs: Fragments,
    bytes: u64,
    started: Instant,
}

fn counts(header: &BlockHeader) -> Result<(u64, u64)> {
    if header.output_mmr_size > pos(MAX_LEAVES) || header.kernel_mmr_size > MAX_SIZE {
        return Err("m6_block_size");
    }
    let leaves = header.output_mmr_count();
    let kernels = header.kernel_mmr_count();
    if pos(leaves) != header.output_mmr_size || pos(kernels) != header.kernel_mmr_size {
        return Err("m6_block_size");
    }
    Ok((leaves, kernels))
}

impl ArchiveBlocks {
    pub(super) fn new(
        r: &BlockHeader,
        archive: &BlockHeader,
        output: (u64, u64),
        proof: (u64, u64),
        mut header_at: impl FnMut(u64) -> Option<BlockHeader>,
    ) -> Result<Self> {
        let started = Instant::now();
        let (n, mut kernels) = counts(r)?;
        let (limit, kernel_limit) = counts(archive)?;
        if r.height >= archive.height || n >= limit || n == 0 {
            return Err("m6_block_range");
        }
        let outputs = Fragments::new(n, output, limit)?;
        let proofs = Fragments::new(n, proof, limit)?;
        let end = outputs.end.max(proofs.end);
        if end == n {
            return Err("m6_block_unneeded");
        }
        let mut todo = VecDeque::new();
        let (mut height, mut prev, mut leaves) = (r.height, r.hash(), n);
        while leaves < end {
            if todo.len() >= MAX_BLOCKS || started.elapsed() >= MAX_TIME {
                return Err("m6_block_budget");
            }
            height = height
                .checked_add(1)
                .filter(|h| *h <= archive.height)
                .ok_or("m6_block_range")?;
            let h = header_at(height).ok_or("m6_block_headers")?;
            let full = full_header(&h).ok_or("m6_block_header")?;
            if h.height != height
                || h.prev_hash != prev
                || (height == archive.height && Some(full) != full_header(archive))
            {
                return Err("m6_block_branch");
            }
            let (to, k) = counts(&h)?;
            if !(leaves < to && to <= limit && kernels < k && k <= kernel_limit) {
                return Err("m6_block_growth");
            }
            let growth = to.checked_sub(leaves).ok_or("m6_block_growth")?;
            let new_kernels = k.checked_sub(kernels).ok_or("m6_block_growth")?;
            prev = h.hash();
            todo.push_back(Expected {
                height,
                hash: prev,
                full,
                outputs: growth,
                kernels: new_kernels,
            });
            leaves = to;
            kernels = k;
        }
        Ok(Self {
            todo,
            index: n,
            outputs,
            proofs,
            bytes: 0,
            started,
        })
    }

    pub(super) fn needed(&self) -> Result<Option<(u64, Hash)>> {
        if self.started.elapsed() >= MAX_TIME
            || (!self.todo.is_empty() && self.bytes.saturating_add(BLOCK_RESERVE) > MAX_BYTES)
        {
            return Err("m6_block_budget");
        }
        Ok(self.todo.front().map(|b| (b.height, b.hash)))
    }

    pub(super) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(super) fn push(&mut self, block: &Block) -> Result<()> {
        let (height, hash) = self.needed()?.ok_or("m6_block_extra")?;
        let expected = self.todo.front().ok_or("m6_block_extra")?;
        if height != block.header.height
            || block.hash() != hash
            || full_header(&block.header) != Some(expected.full)
        {
            return Err("m6_block_header");
        }
        // P2P delivered a size-limited UntrustedBlock. Check the whole body,
        // including any outputs beyond S in the final block. The adapter's
        // per-peer counters measure wire traffic; here count encoded bodies.
        if block
            .outputs()
            .iter()
            .any(|o| o.proof.plen != SINGLE_BULLET_PROOF_SIZE)
        {
            return Err("m6_block_body");
        }
        let mut size = Size::default();
        serialize(&mut size, ProtocolVersion::local(), block).map_err(|_| "m6_block_encoding")?;
        self.bytes = self.bytes.saturating_add(size.0);
        if self.bytes > MAX_BYTES {
            return Err("m6_block_budget");
        }
        if u64::try_from(block.outputs().len()).ok() != Some(expected.outputs)
            || u64::try_from(block.kernels().len()).ok() != Some(expected.kernels)
            || block.validate_read().is_err()
        {
            return Err("m6_block_body");
        }
        let mut outputs = self.outputs.clone();
        let mut proofs = self.proofs.clone();
        let mut index = self.index;
        for output in block.outputs() {
            if index >= outputs.end.max(proofs.end) {
                break;
            }
            outputs.add(index, &output.identifier)?;
            proofs.add(index, &output.proof)?;
            index = index.checked_add(1).ok_or("m6_block_size")?;
        }
        if self.started.elapsed() >= MAX_TIME {
            return Err("m6_block_budget");
        }
        self.outputs = outputs;
        self.proofs = proofs;
        self.index = index;
        self.todo.pop_front();
        Ok(())
    }

    pub(super) fn finish(self) -> Result<(Vec<Hash>, Vec<Hash>)> {
        if self.needed()?.is_some()
            || self.outputs.first != self.outputs.end
            || self.proofs.first != self.proofs.end
        {
            return Err("m6_block_incomplete");
        }
        Ok((self.outputs.hashes, self.proofs.hashes))
    }
}
