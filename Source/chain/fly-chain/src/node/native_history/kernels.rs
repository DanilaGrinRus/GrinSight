//! Only the worker owns this state. Any error discards the candidate.
//! Header hashes in Grin commit to the PoW solution; always compare the
//! complete header at branch boundaries.
use super::{Failure, Result};
use crate::node::zerorisk::VerifiedPair;
use fly_chain_state::mmr::{Builder, MAX_SIZE};
use grin_core::{
    core::{
        block::HeaderVersion,
        committed::sum_commits,
        hash::{Hash, Hashed},
        pmmr,
        transaction::{KernelFeatures, NRDRelativeHeight},
        BlockHeader, Transaction, TxKernel,
    },
    global,
};
use grin_util::secp::pedersen::Commitment;
use std::collections::{HashMap, VecDeque};

pub(super) fn leaves(size: u64) -> Result<u64> {
    if size == 0 || size > MAX_SIZE || pmmr::peak_map_height(size).1 != 0 {
        return Err(Failure("native_size"));
    }
    Ok(pmmr::n_leaves(size))
}

#[derive(Clone)]
pub(super) struct Boundary {
    pub header: BlockHeader,
    pub count: u64,
    pub peaks: Vec<Hash>,
    pub excess: Commitment,
}

impl Boundary {
    pub(super) fn from_pair(pair: &VerifiedPair) -> Result<Self> {
        Ok(Self {
            header: pair.header().clone(),
            count: pair.kernels(),
            peaks: pair.peaks().to_vec(),
            excess: pair.raw_excess().ok_or(Failure("native_sum"))?,
        })
    }
}

// Same key, one-based PMMR position and height as Grin's recent kernel
// index. No rollback inside a worker. Once MAX blocks old, a position can
// no longer constrain any valid NRD kernel.
#[derive(Default)]
pub(super) struct Recent {
    index: HashMap<[u8; 33], (u64, u64)>,
    entries: VecDeque<([u8; 33], u64, u64)>,
}

impl Recent {
    pub(super) fn check(&mut self, h: &BlockHeader, pos: u64, k: &TxKernel) -> Result<()> {
        match k.features {
            KernelFeatures::HeightLocked { lock_height, .. } if lock_height > h.height => {
                return Err(Failure("native_lock_height"));
            }
            KernelFeatures::NoRecentDuplicate {
                relative_height, ..
            } => {
                if !global::is_nrd_enabled() || h.version < HeaderVersion(4) {
                    return Err(Failure("native_nrd_disabled"));
                }
                let interval = u64::from(relative_height);
                NRDRelativeHeight::new(interval).map_err(|_| Failure("native_nrd_interval"))?;
                while let Some(&(excess, height, old_pos)) = self.entries.front() {
                    if h.height.saturating_sub(height) < NRDRelativeHeight::MAX {
                        break;
                    }
                    if self.index.get(&excess) == Some(&(height, old_pos)) {
                        self.index.remove(&excess);
                    }
                    self.entries.pop_front();
                }
                let key = k.excess.0;
                if self.index.get(&key).is_some_and(|&(height, old_pos)| {
                    pos <= old_pos || h.height.saturating_sub(height) < interval
                }) {
                    return Err(Failure("native_nrd_interval"));
                }
                self.index.insert(key, (h.height, pos));
                self.entries.push_back((key, h.height, pos));
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Frontier {
    tree: Builder,
    pub tip: Option<BlockHeader>,
    pub count: u64,
    sum: Option<Commitment>,
    pending: Vec<Commitment>,
    recent: Recent,
}

impl Frontier {
    pub(super) fn needed(&self, header: &BlockHeader) -> Result<usize> {
        match &self.tip {
            None if header.height == 0 => {}
            Some(prev)
                if prev.height.checked_add(1) == Some(header.height)
                    && header.prev_hash == prev.hash() => {}
            _ => return Err(Failure("native_branch")),
        }
        let n = leaves(header.kernel_mmr_size)?.saturating_sub(self.count);
        if n == 0 || Transaction::weight_by_iok(0, 1, n) > global::max_block_weight() {
            return Err(Failure("native_size"));
        }
        usize::try_from(n).map_err(|_| Failure("native_size"))
    }

    // A segment or 256-kernel verification group may bisect a block.
    // Gather exactly one block first, and check the sorted unique kernel
    // sequence across those splits. A failed batch is always rejected.
    pub(super) fn apply(
        &mut self,
        header: BlockHeader,
        kernels: &[TxKernel],
        individual: bool,
    ) -> Result<()> {
        if self.needed(&header)? != kernels.len() {
            return Err(Failure("native_size"));
        }
        if !kernels.is_sorted_by(|left, right| left < right) {
            return Err(Failure("native_order"));
        }
        if !kernels.iter().any(TxKernel::is_coinbase) {
            return Err(Failure("native_coinbase"));
        }
        for group in kernels.chunks(256) {
            if individual || group.len() == 1 {
                for kernel in group {
                    kernel.verify().map_err(|_| Failure("native_signature"))?;
                }
            } else {
                TxKernel::batch_sig_verify(group).map_err(|_| Failure("native_signature"))?;
            }
        }
        for kernel in kernels {
            let pos = self
                .tree
                .push_leaf(kernel)
                .map_err(|_| Failure("native_position"))?;
            if pos != pmmr::insertion_to_pmmr_index(self.count) {
                return Err(Failure("native_position"));
            }
            self.recent.check(&header, pos.saturating_add(1), kernel)?;
            self.count = self.count.checked_add(1).ok_or(Failure("native_size"))?;
            self.pending.push(kernel.excess);
        }
        if self.tree.size() != header.kernel_mmr_size || self.tree.root() != header.kernel_root {
            return Err(Failure("native_root"));
        }
        if self.pending.len() >= 2048 {
            self.flush()?;
        }
        self.tip = Some(header);
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<Commitment> {
        if !self.pending.is_empty() {
            self.pending.extend(self.sum);
            self.sum = Some(
                sum_commits(std::mem::take(&mut self.pending), Vec::new())
                    .map_err(|_| Failure("native_sum"))?,
            );
        }
        self.sum.ok_or(Failure("native_sum"))
    }

    pub(super) fn seal(&mut self, boundary: &Boundary) -> Result<()> {
        if self.tip.as_ref() != Some(&boundary.header)
            || self.count != boundary.count
            || self.tree.size() != boundary.header.kernel_mmr_size
            || self.tree.root() != boundary.header.kernel_root
            || self.tree.hashes() != boundary.peaks
        {
            return Err(Failure("native_m5"));
        }
        if self.flush()? != boundary.excess {
            return Err(Failure("native_sum"));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn test_interval(start: BlockHeader, tree: Builder) -> Result<Self> {
        if tree.size() != start.kernel_mmr_size || tree.root() != start.kernel_root {
            return Err(Failure("native_root"));
        }
        // This interval has no independently known starting excess. It
        // exercises root and signature checks only, never the spending gate.
        Ok(Self {
            count: leaves(tree.size())?,
            tree,
            tip: Some(start),
            ..Self::default()
        })
    }

    #[cfg(test)]
    pub(super) fn test_tail(boundary: &Boundary) -> Result<Self> {
        let tree = Builder::from_peaks(boundary.header.kernel_mmr_size, &boundary.peaks)
            .ok_or(Failure("native_m5"))?;
        let mut state = Self {
            tree,
            tip: Some(boundary.header.clone()),
            count: boundary.count,
            sum: Some(boundary.excess),
            ..Self::default()
        };
        state.seal(boundary)?;
        Ok(state)
    }

    #[cfg(test)]
    pub(super) fn peaks(&self) -> Vec<Hash> {
        self.tree.hashes()
    }
}
