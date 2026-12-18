//! The accumulator of the bitmap of unspent outputs, kept so that a block
//! rehashes only what it changed (0.4.9A).
//!
//! A header commits to the bitmap through an MMR of its 1024-bit chunks.
//! The node's accumulator rebuilds that MMR from the first chunk a block
//! touches to the end; a block spending an old output then rehashes nearly
//! all of it - some ten milliseconds a block on the main network, and every
//! start applies again all the blocks kept since the archive header. Here
//! the chunks a block touched are hashed again with their way to the top,
//! and new chunks are pushed as the node pushes them. The result is the
//! node's own: same chunks, same hashes, same root, compared with the
//! node's accumulator in this crate's tests.
use croaring::Bitmap;
use grin_chain::txhashset::BitmapChunk;
use grin_core::core::hash::{Hash, ZERO_HASH};
use grin_core::core::pmmr;
use grin_core::ser::PMMRIndexHashable;
use std::sync::Arc;

/// Bits in a chunk.
const BITS: u64 = 1024;

// A candidate and the committed accumulator share untouched pages. Each
// mutation must detach its page first, including truncation during undo.
const PAGE: usize = 64;

#[derive(Clone, Default)]
struct Pages<T>(Vec<Arc<Vec<T>>>);

impl<T: Clone> Pages<T> {
    fn len(&self) -> usize {
        self.0.last().map_or(0, |last| {
            self.0.len().saturating_sub(1).saturating_mul(PAGE).saturating_add(last.len())
        })
    }

    fn get(&self, at: usize) -> Option<&T> {
        self.0.get(at / PAGE)?.get(at % PAGE)
    }

    fn get_mut(&mut self, at: usize) -> Option<&mut T> {
        Arc::make_mut(self.0.get_mut(at / PAGE)?).get_mut(at % PAGE)
    }

    fn push(&mut self, value: T) {
        if let Some(last) = self.0.last_mut().filter(|page| page.len() < PAGE) {
            Arc::make_mut(last).push(value);
        } else {
            let mut page = Vec::with_capacity(PAGE);
            page.push(value);
            self.0.push(Arc::new(page));
        }
    }

    fn truncate(&mut self, count: usize) {
        if count >= self.len() {
            return;
        }
        self.0.truncate(count.div_ceil(PAGE));
        let tail = count % PAGE;
        if tail != 0 {
            if let Some(last) = self.0.last_mut() {
                Arc::make_mut(last).truncate(tail);
            }
        }
    }
}

/// The chunks of the bitmap and every node of their MMR.
#[derive(Clone, Default)]
pub struct Chunks {
    chunks: Pages<BitmapChunk>,
    nodes: Pages<Hash>,
}

fn chunk_of(index: u64) -> usize {
    usize::try_from(index / BITS).unwrap_or(usize::MAX)
}

impl Chunks {
    /// The accumulator of `bitmap` in `count` chunks: the count the node's
    /// accumulator has for it. `None` if a bit lies beyond them.
    pub fn of(bitmap: &Bitmap, count: u64) -> Option<Chunks> {
        let count = usize::try_from(count).ok()?;
        let mut chunks = vec![BitmapChunk::new(); count];
        for index in bitmap.iter().map(u64::from) {
            chunks.get_mut(chunk_of(index))?.set(index % BITS, true);
        }
        let mut built = Chunks::default();
        for chunk in chunks {
            built.push(chunk);
        }
        Some(built)
    }

    /// How many chunks there are.
    pub fn count(&self) -> u64 {
        u64::try_from(self.chunks.len()).unwrap_or(u64::MAX)
    }

    fn push(&mut self, chunk: BitmapChunk) {
        let leaf = self.size();
        let mut hash = chunk.hash_with_index(leaf);
        self.chunks.push(chunk);
        self.nodes.push(hash);
        // hash with the peaks just before it, as the node's push does
        let (peak_map, _) = pmmr::peak_map_height(leaf);
        let mut pos = leaf;
        let mut peak = 1u64;
        while peak_map & peak != 0 {
            let left = pos.saturating_add(1).saturating_sub(peak.saturating_mul(2));
            let left_hash = self.node(left);
            peak = peak.saturating_mul(2);
            pos = pos.saturating_add(1);
            hash = (left_hash, hash).hash_with_index(pos);
            self.nodes.push(hash);
        }
    }

    fn size(&self) -> u64 {
        u64::try_from(self.nodes.len()).unwrap_or(u64::MAX)
    }

    fn node(&self, pos: u64) -> Hash {
        usize::try_from(pos).ok().and_then(|at| self.nodes.get(at)).copied().unwrap_or(ZERO_HASH)
    }

    fn set_node(&mut self, pos: u64, hash: Hash) {
        if let Some(slot) = usize::try_from(pos).ok().and_then(|at| self.nodes.get_mut(at)) {
            *slot = hash;
        }
    }

    /// Hash the chunk at `at` again, and its way up to its peak.
    fn rehash(&mut self, at: usize) {
        let Some(chunk) = self.chunks.get(at) else {
            return;
        };
        let mut pos = pmmr::insertion_to_pmmr_index(u64::try_from(at).unwrap_or(u64::MAX));
        self.set_node(pos, chunk.hash_with_index(pos));
        let size = self.size();
        loop {
            let (parent, sibling) = pmmr::family(pos);
            if parent >= size {
                break;
            }
            let pair = if pmmr::is_left_sibling(pos) {
                (self.node(pos), self.node(sibling))
            } else {
                (self.node(sibling), self.node(pos))
            };
            self.set_node(parent, pair.hash_with_index(parent));
            pos = parent;
        }
    }

    /// The bits `touched` changed (sorted, lowest first); `bitmap` is the
    /// bitmap after the change, of `leaves` outputs. The chunks become what
    /// the node's `BitmapAccumulator::apply` makes of the same: from the
    /// chunk of the first touched bit, as many as reach the last bit set.
    pub fn apply(&mut self, touched: &[u64], bitmap: &Bitmap, leaves: u64) -> Option<()> {
        let first = *touched.first()?;
        let from = chunk_of(first);
        let last = bitmap.maximum().map(u64::from);
        if last.is_some_and(|last| last >= leaves) {
            return None;
        }
        let count = match last.filter(|last| *last >= first.saturating_sub(first % BITS)) {
            Some(last) => chunk_of(last).checked_add(1)?,
            None => from,
        };
        let old = self.chunks.len();
        // chunks past the new end hold no set bit: they go, with their nodes
        if count < old {
            self.chunks.truncate(count);
            self.nodes.truncate(usize::try_from(pmmr::insertion_to_pmmr_index(u64::try_from(count).ok()?)).ok()?);
        }
        let kept = self.chunks.len();
        let mut fresh: Vec<BitmapChunk> = vec![BitmapChunk::new(); count.saturating_sub(kept)];
        let mut changed: Vec<usize> = Vec::new();
        // a bit past the last output is clear in the node's chunks: a
        // rollback clears the bits of the outputs it takes away
        for index in touched.iter().copied() {
            let at = chunk_of(index);
            let bit = index < leaves && bitmap.contains(u32::try_from(index).ok()?);
            if at < kept {
                self.chunks.get_mut(at)?.set(index % BITS, bit);
                if changed.last() != Some(&at) {
                    changed.push(at);
                }
            } else if at < count {
                fresh.get_mut(at.checked_sub(kept)?)?.set(index % BITS, bit);
            } else if bit {
                return None;
            }
        }
        for at in changed {
            self.rehash(at);
        }
        for chunk in fresh {
            self.push(chunk);
        }
        Some(())
    }

    /// The root of the MMR of the chunks, as the node's accumulator gives it.
    pub fn root(&self) -> Hash {
        let size = self.size();
        let mut root: Option<Hash> = None;
        for peak in pmmr::peaks(size).into_iter().rev() {
            let hash = self.node(peak);
            root = Some(match root {
                None => hash,
                Some(right) => (hash, right).hash_with_index(size),
            });
        }
        root.unwrap_or(ZERO_HASH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grin_chain::txhashset::BitmapAccumulator;
    use grin_core::core::pmmr::ReadablePMMR;

    #[test]
    fn staged_change_and_undo_do_not_modify_the_published_pages() -> Result<(), String> {
        let edge = u32::try_from(PAGE).map_err(|e| e.to_string())?.saturating_mul(1024);
        let last = edge.saturating_mul(2).saturating_sub(1);
        let mut bitmap = Bitmap::new();
        bitmap.add(7);
        bitmap.add(last);
        let mut node = BitmapAccumulator::new();
        let leaves = u64::from(last).saturating_add(1);
        node.init(bitmap.iter().map(u64::from), leaves).map_err(|e| format!("{e:?}"))?;
        let count = pmmr::n_leaves(node.readonly_pmmr().unpruned_size());
        let published = Chunks::of(&bitmap, count).ok_or("build")?;
        let original = node.root();
        let mut staged = published.clone();
        for (bit, set) in [(edge, true), (last.saturating_add(1), true),
                           (last.saturating_add(1), false), (edge, false)] {
            if set { bitmap.add(bit); } else { bitmap.remove(bit); }
            let index = u64::from(bit);
            let start = BitmapAccumulator::chunk_start_idx(index);
            let size = leaves.max(u64::from(bitmap.maximum().ok_or("empty")?).saturating_add(1));
            node.apply(std::iter::once(index), bitmap.iter().map(u64::from).filter(|i| *i >= start), size)
                .map_err(|e| format!("{e:?}"))?;
            staged.apply(&[index], &bitmap, size).ok_or("change")?;
            assert_eq!(staged.root(), node.root());
            assert_eq!(published.root(), original);
            assert!(Arc::ptr_eq(published.chunks.0.first().ok_or("old")?, staged.chunks.0.first().ok_or("new")?));
            assert!(Arc::ptr_eq(published.nodes.0.first().ok_or("old")?, staged.nodes.0.first().ok_or("new")?));
        }
        assert_eq!(staged.root(), original);
        // Roll back through both a partial page and a complete page.
        bitmap.remove(last);
        let index = u64::from(last);
        node.apply(std::iter::once(index), std::iter::empty(), leaves).map_err(|e| format!("{e:?}"))?;
        staged.apply(&[index], &bitmap, leaves).ok_or("trim")?;
        assert_eq!(staged.root(), node.root());
        bitmap.remove(7);
        node.apply(std::iter::once(7), std::iter::empty(), 0).map_err(|e| format!("{e:?}"))?;
        staged.apply(&[7], &bitmap, 0).ok_or("clear")?;
        assert_eq!(staged.root(), node.root());
        assert_eq!(published.root(), original);
        Ok(())
    }

    /// Random spends and new outputs, and their reversal: the chunks and
    /// the node's accumulator give the same root after every step.
    #[test]
    #[allow(clippy::arithmetic_side_effects)]
    fn the_root_is_the_nodes_after_every_change() {
        let mut seed: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut leaves: u64 = 50_000;
        let mut bitmap = Bitmap::new();
        for _ in 0..3_000 {
            bitmap.add(u32::try_from(next() % leaves).unwrap_or(0));
        }
        bitmap.add(u32::try_from(leaves.saturating_sub(1)).unwrap_or(0));
        let mut node = BitmapAccumulator::new();
        assert!(node.init(bitmap.iter().map(u64::from), leaves).is_ok());
        let count = pmmr::n_leaves(node.readonly_pmmr().unpruned_size());
        let mut ours = Chunks::of(&bitmap, count).unwrap_or_default();
        assert_eq!(ours.root(), node.root());
        for step in 0..1500u64 {
            let mut touched: Vec<u64> = Vec::new();
            // spend a few, some old, then make some new ones; every few
            // steps take back what was made, as a rollback does
            let spends = next() % 4;
            for _ in 0..spends {
                if let Some(index) = bitmap.select(u32::try_from(next() % bitmap.cardinality().max(1)).unwrap_or(0)) {
                    bitmap.remove(index);
                    touched.push(u64::from(index));
                }
            }
            if step % 7 == 6 {
                let gone = next() % 3000;
                let new_leaves = leaves.saturating_sub(gone).max(1);
                for index in new_leaves..leaves {
                    if bitmap.contains(u32::try_from(index).unwrap_or(0)) {
                        bitmap.remove(u32::try_from(index).unwrap_or(0));
                        touched.push(index);
                    }
                }
                leaves = new_leaves;
            } else {
                let made = next() % 2500 + 1;
                for _ in 0..made {
                    bitmap.add(u32::try_from(leaves).unwrap_or(0));
                    touched.push(leaves);
                    leaves = leaves.saturating_add(1);
                }
            }
            touched.sort_unstable();
            touched.dedup();
            let Some(first) = touched.first().copied() else { continue };
            let from = BitmapAccumulator::chunk_start_idx(first);
            assert!(node.apply(touched.iter().copied(), bitmap.iter().map(u64::from).filter(|i| *i >= from), leaves).is_ok());
            assert!(ours.apply(&touched, &bitmap, leaves).is_some(), "step {step}");
            assert_eq!(ours.root(), node.root(), "step {step}");
        }
    }
}
