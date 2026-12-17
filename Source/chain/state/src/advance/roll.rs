//! Extra leaves follow the same apply/undo transaction as the live trees.
//! Rebuilt from fully verified journal records on open. No sidecar is trusted.
use super::*;
use crate::compact::Snapshot;
use grin_core::core::{OutputIdentifier, TxKernel};

pub(super) struct Delta {
    base: BlockHeader,
    ids: Vec<OutputIdentifier>,
    kernels: Vec<TxKernel>,
}

fn counts(base: &BlockHeader, target: &BlockHeader) -> Option<(usize, usize)> {
    Some((
        usize::try_from(
            target
                .output_mmr_count()
                .checked_sub(base.output_mmr_count())?,
        )
        .ok()?,
        usize::try_from(
            pmmr::n_leaves(target.kernel_mmr_size)
                .checked_sub(pmmr::n_leaves(base.kernel_mmr_size))?,
        )
        .ok()?,
    ))
}

impl Delta {
    pub(super) fn new(base: &BlockHeader) -> Self {
        Self {
            base: base.clone(),
            ids: Vec::new(),
            kernels: Vec::new(),
        }
    }
    pub(super) fn append(&mut self, block: &Block) -> bool {
        // Bound preparation even when a reader holds the old archive indefinitely.
        let Some((o, k)) = counts(&self.base, &block.header) else {
            return false;
        };
        if o > 262_144
            || k > 131_072
            || self.ids.len().checked_add(block.outputs().len()) != Some(o)
            || self.kernels.len().checked_add(block.kernels().len()) != Some(k)
            || self.ids.try_reserve(block.outputs().len()).is_err()
            || self.kernels.try_reserve(block.kernels().len()).is_err()
        {
            return false;
        }
        self.ids
            .extend(block.outputs().iter().map(|output| output.identifier()));
        self.kernels.extend_from_slice(block.kernels());
        true
    }
    pub(super) fn rewind(&mut self, h: &BlockHeader) {
        if let Some((o, k)) = counts(&self.base, h) {
            self.ids.truncate(o);
            self.kernels.truncate(k);
        }
    }
}

impl Live {
    /// Extra full equation at a proposed archive preceding the M5 anchor.
    /// Both ends and every intervening kernel belong to this live generation.
    pub fn sums_before_origin(
        &self,
        at: &BlockHeader,
        origin: &BlockHeader,
    ) -> Option<(grin_util::secp::pedersen::Commitment, grin_util::secp::pedersen::Commitment)> {
        let delta = self.delta.as_ref()?;
        let verified = self.tally_at(origin.height)?;
        if verified.header() != origin || at.height >= origin.height {
            return None;
        }
        let depth = usize::try_from(self.header.height.checked_sub(at.height)?).ok()?;
        let entry = self.undo.get(self.undo.len().checked_sub(depth)?)?;
        let cursor = entry.audit.as_ref()?;
        if &entry.header != at || cursor.at().1 != at {
            return None;
        }
        let (_, first) = counts(&delta.base, at)?;
        let (_, end) = counts(&delta.base, origin)?;
        let tail = delta.kernels.get(first..end)?;
        cursor.before_origin(verified, tail.iter().map(|kernel| kernel.excess).collect())
    }

    /// Freeze only the target leaves, bitmap and peaks, never the complete live UTXO map.
    pub fn archive_snapshot(&self, target: &BlockHeader) -> Option<Snapshot> {
        let d = self.delta.as_ref()?;
        let depth = usize::try_from(self.header.height.checked_sub(target.height)?).ok()?;
        let (h, rp, kernels) = if depth == 0 {
            (&self.header, &self.rangeproofs, &self.kernels)
        } else {
            let u = self.undo.get(self.undo.len().checked_sub(depth)?)?;
            (&u.header, &u.rangeproofs, &u.kernels)
        };
        if h != target || h.height <= d.base.height {
            return None;
        }
        let (o, k) = counts(&d.base, h)?;
        Some(Snapshot {
            base: d.base.clone(),
            header: h.clone(),
            bitmap: self.bitmap_at(h.height)?,
            rangeproofs: rp.clone(),
            kernels: kernels.clone(),
            ids: d.ids.get(..o)?.to_vec(),
            new_kernels: d.kernels.get(..k)?.to_vec(),
        })
    }
}
