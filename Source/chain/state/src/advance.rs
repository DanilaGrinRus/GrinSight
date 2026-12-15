//! The state carried forward block by block, and back.
//!
//! A header commits to the state after its block: the roots of the output,
//! rangeproof and kernel MMRs, the root of the bitmap of unspent outputs,
//! the sizes of the MMRs. From the state before a block and the block's
//! contents those are computed here and compared with the header - a header
//! of the verified header chain, handed in by the caller, never the copy
//! that travels with the block. A block whose contents give other roots is
//! not the block that header is about.
//!
//! The roots say that the contents are what the header commits to; they do
//! not say the contents are valid. That is the node's own block check -
//! weights, order, sums, range proofs, kernel signatures - and it is run on
//! every block when it first arrives. A block read back from this
//! program's own file was checked then; whatever happened to the file
//! since, the roots tell.
//!
//! Global sums require the separate authenticated kernel boundary.
//! Until that boundary is available the state is provisional.
//! A coinbase spend requires a known maturity
//! boundary from the verified headers.
#[cfg(feature = "gs11")]
mod roll;
use crate::archive::State;
use crate::chunks::Chunks;
use crate::mmr::Builder;
use croaring::Bitmap;
use grin_chain::txhashset::BitmapAccumulator;
use grin_core::core::pmmr::ReadablePMMR;
use grin_core::core::hash::{Hash, Hashed};
use grin_core::core::pmmr;
use grin_core::core::{Block, BlockHeader, CommitWrapper, OutputFeatures};
use grin_core::ser::{self, PMMRIndexHashable, ProtocolVersion};
use std::collections::{HashMap, HashSet, VecDeque};

/// How much of a block is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// Everything: the node's block check, then the roots.
    Arrived,
    /// The roots only: for a block that passed [`Check::Arrived`] before
    /// and has been kept in this program's file since.
    Kept,
}

/// Why a block was not applied. The state is as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Not the block that follows the state.
    NotNext,
    /// The header that came with the block is not the verified header.
    Header,
    /// The node's block check fails: the contents are not a valid block.
    Body,
    /// An input spends an output that is not unspent in the state.
    Input,
    /// An input spends a coinbase output that is too young.
    Immature,
    /// A coinbase spend cannot be checked without an earlier verified header.
    MaturityUnknown,
    /// An output has the commitment of an output that is unspent.
    Duplicate,
    /// The contents do not give the roots the header commits to.
    Roots,
    /// The raw global commitments no longer balance under this header.
    Sums,
    /// A count or position beyond what this program handles.
    Range,
}

/// The verified output boundary for spending a coinbase at this height.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maturity {
    /// All output positions strictly below this boundary may be spent.
    KnownBelow(u64),
    /// The chain does not carry the required verified header.
    Unknown,
}

impl Maturity {
    /// Determine the boundary only from the verified header at the maturity height.
    pub fn at(height: u64, verified: impl FnOnce(u64) -> Option<BlockHeader>) -> Self {
        Self::try_at(height, |last| Ok(verified(last))).unwrap_or_else(|never: std::convert::Infallible| match never {})
    }

    /// Distinguish a missing verified header from a failed read.
    pub fn try_at<E>(height: u64, verified: impl FnOnce(u64) -> Result<Option<BlockHeader>, E>) -> Result<Self, E> {
        let Some(last) = height.checked_sub(grin_core::global::coinbase_maturity()) else {
            return Ok(Self::KnownBelow(0));
        };
        Ok(verified(last)?.map_or(Self::Unknown, |header| Self::KnownBelow(header.output_mmr_size)))
    }
}

/// What a block did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Applied {
    /// Outputs spent.
    pub spent: usize,
    /// Outputs created.
    pub created: usize,
}

/// An unspent output: where it is in the output MMR and what kind it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Unspent {
    /// Position in the output MMR.
    pub pos: u64,
    /// Coinbase or plain.
    pub features: OutputFeatures,
}

/// What it takes to take a block back: the header and the peaks before it,
/// and what it spent and created. The accumulator of the bitmap is not
/// kept - it is megabytes, and there is a record like this for every block
/// since the archive header; it is rebuilt from the bitmap instead.
struct Undo {
    audit: Option<crate::tally::Cursor>,
    header: BlockHeader,
    outputs: Builder,
    rangeproofs: Builder,
    kernels: Builder,
    spent: Vec<([u8; 33], Unspent)>,
    created: Vec<([u8; 33], u64)>,
}

/// A checked candidate can be written before publishing it in memory.
/// On write failure it is simply dropped, without a compensating undo.
pub(crate) struct Prepared<'a> {
    block: &'a Block,
    verified: &'a BlockHeader,
    audit: Option<crate::tally::Cursor>,
    outputs: Builder,
    rangeproofs: Builder,
    kernels: Builder,
    accumulator: Chunks,
    bitmap: Bitmap,
    spent: Vec<([u8; 33], Unspent)>,
    created: Vec<([u8; 33], Unspent)>,
}

/// The state after some block, with the way back to the archive header.
pub struct Live {
    #[cfg(feature = "gs11")]
    delta: Option<roll::Delta>,
    audit: Option<crate::tally::Cursor>,
    header: BlockHeader,
    /// The bitmap's accumulator, rehashed only where a block changes it.
    accumulator: Chunks,
    bitmap: Bitmap,
    unspent: HashMap<[u8; 33], Unspent>,
    outputs: Builder,
    rangeproofs: Builder,
    kernels: Builder,
    undo: VecDeque<Undo>,
}

fn leaf_index(pos: u64) -> Option<u32> {
    u32::try_from(pmmr::n_leaves(pos.checked_add(1)?).checked_sub(1)?).ok()
}

/// The bytes of a header, all of them. Two headers with the same hash can
/// differ: the hash of a header is the hash of its proof of work alone, and
/// it is the proof's validity that binds it to the rest.
fn header_bytes(header: &BlockHeader) -> Option<Vec<u8>> {
    ser::ser_vec(header, ProtocolVersion::local()).ok()
}

impl Live {
    /// The state collected at the archive header, ready to be carried
    /// forward.
    pub fn new(state: State) -> Option<Live> {
        let bitmap = state.bitmap.as_bitmap().ok()?;
        // the same chunks as the collected accumulator, hashed the same way
        let count = pmmr::n_leaves(state.bitmap.readonly_pmmr().unpruned_size());
        let accumulator = Chunks::of(&bitmap, count)?;
        if accumulator.root() != state.bitmap.root() {
            return None;
        }
        let unspent: HashMap<[u8; 33], Unspent> = state
            .unspent
            .iter()
            .map(|(pos, id)| {
                (
                    id.commit.0,
                    Unspent {
                        pos: *pos,
                        features: id.features,
                    },
                )
            })
            .collect();
        // two unspent outputs with one commitment cannot be
        if unspent.len() != state.unspent.len() {
            return None;
        }
        Some(Live {
            #[cfg(feature = "gs11")]
            delta: Some(roll::Delta::new(&state.header)),
            audit: None,
            header: state.header,
            accumulator,
            bitmap,
            unspent,
            outputs: state.outputs,
            rangeproofs: state.rangeproofs,
            kernels: state.kernels,
            undo: VecDeque::new(),
        })
    }

    /// Global sums, only when verified for this exact header.
    pub fn tally(&self) -> Option<&crate::tally::Verified> {
        self.audit.as_ref()?.checked()
    }

    /// Source used to extend this snapshot. Includes a partial bridge to M5,
    /// so this identity is for retry control only. Only tally() attests sums.
    pub fn sum_basis(&self) -> Option<&crate::tally::Basis> {
        self.audit.as_ref().map(|cursor| cursor.at().0)
    }

    /// Previously verified raw sums for a replacement archive on this branch.
    pub fn tally_at(&self, height:u64) -> Option<&crate::tally::Verified>{
        let depth=usize::try_from(self.header.height.checked_sub(height)?).ok()?;
        if depth==0{return self.tally()}
        let entry=self.undo.get(self.undo.len().checked_sub(depth)?)?;
        let checked=entry.audit.as_ref()?.checked()?;
        (checked.header()==&entry.header && entry.header.height==height).then_some(checked)
    }

    pub(crate) fn associate(&mut self, cursor:&crate::tally::Cursor)->Result<(),crate::tally::Failure>{
        use crate::tally::Failure;
        let h=cursor.at().1;
        let depth=usize::try_from(self.header.height.checked_sub(h.height).ok_or(Failure::Branch)?).map_err(|_|Failure::Size)?;
        if depth==0 {
            if *h!=self.header{return Err(Failure::Branch)}
            self.audit=Some(cursor.clone());
        } else if let Some(index)=self.undo.len().checked_sub(depth) {
            let item=self.undo.get_mut(index).ok_or(Failure::Size)?;
            if *h!=item.header{return Err(Failure::Branch)}
            item.audit=Some(cursor.clone());
        }
        Ok(())
    }

    /// The header the state is at.
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }

    /// How many blocks can be taken back.
    pub fn depth(&self) -> usize {
        self.undo.len()
    }

    pub(crate) fn commitments(&self) -> Vec<grin_util::secp::pedersen::Commitment> {
        self.unspent.keys().copied().map(grin_util::secp::pedersen::Commitment).collect()
    }

    /// Compare all identifiers, positions and features without two sorted copies.
    #[cfg(feature = "gs11")]
    pub fn same_outputs(&self, other: &Self) -> bool {
        self.unspent == other.unspent
    }

    /// Independent check of the entire live map, without sorting by position.
    #[cfg(feature = "gs11")]
    pub fn sum_outputs(&self, workers: usize) -> Result<grin_util::secp::pedersen::Commitment, crate::tally::Failure> {
        crate::tally::sum_outputs(&self.commitments(), workers)
    }

    /// How many outputs are unspent.
    pub fn unspent_count(&self) -> usize {
        self.unspent.len()
    }

    /// The unspent output with this commitment, if there is one.
    pub fn unspent(&self, commitment: &[u8; 33]) -> Option<Unspent> {
        self.unspent.get(commitment).copied()
    }

    /// The bitmap of unspent outputs as it is now.
    pub fn bitmap(&self) -> &Bitmap {
        &self.bitmap
    }

    /// The bitmap of unspent outputs as it was after the block at
    /// `height`: the bitmap now, with what every later block spent put
    /// back and what it created taken out. `None` if `height` is above the
    /// state, or below what can still be taken back.
    pub fn bitmap_at(&self, height: u64) -> Option<Bitmap> {
        let depth = u64::try_from(self.undo.len()).ok()?;
        if height > self.header.height || height < self.header.height.checked_sub(depth)? {
            return None;
        }
        let mut bitmap = self.bitmap.clone();
        // each record holds the header before its block
        for undo in self.undo.iter().rev().take_while(|undo| undo.header.height >= height) {
            for (_, pos) in &undo.created {
                bitmap.remove(leaf_index(*pos)?);
            }
            for (_, unspent) in &undo.spent {
                bitmap.add(leaf_index(unspent.pos)?);
            }
        }
        Some(bitmap)
    }

    /// The unspent outputs now whose position is from `first` to `last`:
    /// `(position, commitment, coinbase)`, in order.
    pub fn unspent_between(&self, first: u64, last: u64) -> Vec<(u64, [u8; 33], bool)> {
        let mut all: Vec<(u64, [u8; 33], bool)> = self
            .unspent
            .iter()
            .filter(|(_, unspent)| (first..=last).contains(&unspent.pos))
            .map(|(commitment, unspent)| (unspent.pos, *commitment, unspent.features == OutputFeatures::Coinbase))
            .collect();
        all.sort_unstable_by_key(|(pos, _, _)| *pos);
        all
    }

    /// The roots the state gives: of the outputs together with the bitmap,
    /// of the range proofs, of the kernels.
    pub fn roots(&self) -> (Hash, Hash, Hash) {
        let outputs = (self.outputs.root(), self.accumulator.root()).hash_with_index(self.outputs.size());
        (outputs, self.rangeproofs.root(), self.kernels.root())
    }

    /// Apply the block that follows the state. `verified` is the header of
    /// that block from the verified header chain.
    pub fn apply(&mut self, block: &Block, verified: &BlockHeader, check: Check, maturity: Maturity) -> Result<Applied, Rejected> {
        let candidate = self.prepare(block, verified, check, maturity)?;
        Ok(self.commit(candidate))
    }

    pub(crate) fn prepare<'a>(&self, block: &'a Block, verified: &'a BlockHeader, check: Check, maturity: Maturity) -> Result<Prepared<'a>, Rejected> {
        if verified.prev_hash != self.header.hash() || self.header.height.checked_add(1) != Some(verified.height) {
            return Err(Rejected::NotNext);
        }
        if header_bytes(&block.header).is_none_or(|bytes| Some(bytes) != header_bytes(verified)) {
            return Err(Rejected::Header);
        }
        // the inputs: every one an output that is unspent, none twice
        let inputs: Vec<CommitWrapper> = block.inputs().into();
        let mut spent: Vec<([u8; 33], Unspent)> = Vec::with_capacity(inputs.len());
        // Keep consensus order in the vectors. Small batches are faster
        // to scan than to allocate and populate a separate index for.
        const LINEAR_LIMIT: usize = 16;
        let mut inputs_seen = (inputs.len() > LINEAR_LIMIT).then(|| HashSet::with_capacity(inputs.len()));
        for input in &inputs {
            let commitment = input.commitment().0;
            let found = self.unspent.get(&commitment).ok_or(Rejected::Input)?;
            if inputs_seen.as_mut().map_or_else(
                || spent.iter().any(|(seen, _)| *seen == commitment),
                |seen| !seen.insert(commitment),
            ) {
                return Err(Rejected::Input);
            }
            if found.features == OutputFeatures::Coinbase {
                match maturity {
                    Maturity::KnownBelow(size) if found.pos >= size => return Err(Rejected::Immature),
                    Maturity::KnownBelow(_) => {}
                    Maturity::Unknown => return Err(Rejected::MaturityUnknown),
                }
            }
            spent.push((commitment, *found));
        }
        if check == Check::Arrived && block.validate(&self.header.total_kernel_offset).is_err() {
            return Err(Rejected::Body);
        }
        // the three MMRs, on copies
        let (mut outputs, mut rangeproofs, mut kernels) = (self.outputs.clone(), self.rangeproofs.clone(), self.kernels.clone());
        let mut bitmap = self.bitmap.clone();
        let mut touched: Vec<u64> = Vec::new();
        for (_, unspent) in &spent {
            let index = leaf_index(unspent.pos).ok_or(Rejected::Range)?;
            bitmap.remove(index);
            touched.push(u64::from(index));
        }
        let mut created: Vec<([u8; 33], Unspent)> = Vec::with_capacity(block.outputs().len());
        let mut outputs_seen = (block.outputs().len() > LINEAR_LIMIT).then(|| HashSet::with_capacity(block.outputs().len()));
        for output in block.outputs() {
            let pos = outputs.push_leaf(&output.identifier()).map_err(|_| Rejected::Range)?;
            if rangeproofs.push_leaf(&output.proof()).map_err(|_| Rejected::Range)? != pos {
                return Err(Rejected::Roots);
            }
            let index = leaf_index(pos).ok_or(Rejected::Range)?;
            bitmap.add(index);
            touched.push(u64::from(index));
            let commitment = output.commitment().0;
            // an output with the commitment of one that is unspent - before
            // this block or made in it - cannot be
            let taken = self.unspent.contains_key(&commitment) && !inputs_seen.as_ref().map_or_else(
                || spent.iter().any(|(gone, _)| *gone == commitment),
                |seen| seen.contains(&commitment),
            );
            if taken || outputs_seen.as_mut().map_or_else(
                || created.iter().any(|(seen, _)| *seen == commitment),
                |seen| !seen.insert(commitment),
            ) {
                return Err(Rejected::Duplicate);
            }
            created.push((
                commitment,
                Unspent {
                    pos,
                    features: output.features(),
                },
            ));
        }
        for kernel in block.kernels() {
            kernels.push_leaf(kernel).map_err(|_| Rejected::Range)?;
        }
        // Compare the reconstructed lengths separately, as txhashset::validate_sizes does.
        // A tree root alone does not authenticate the separate size fields.
        if outputs.size() != verified.output_mmr_size
            || rangeproofs.size() != verified.output_mmr_size
            || kernels.size() != verified.kernel_mmr_size
        {
            return Err(Rejected::Roots);
        }
        if rangeproofs.root() != verified.range_proof_root || kernels.root() != verified.kernel_root {
            return Err(Rejected::Roots);
        }
        // the bitmap: its accumulator, the chunks touched hashed again
        touched.sort_unstable();
        touched.dedup();
        let leaves = pmmr::n_leaves(outputs.size());
        let fits = |accumulator: &Chunks| (outputs.root(), accumulator.root()).hash_with_index(outputs.size()) == verified.output_root;
        let mut accumulator = self.accumulator.clone();
        let quick = touched.is_empty() || accumulator.apply(&touched, &bitmap, leaves).is_some();
        if !quick || !fits(&accumulator) {
            // The node's own accumulator decides: a block is refused only
            // if the root it gives does not fit either. A fault in the
            // chunks then costs time, never a valid block.
            accumulator = self.by_the_node(&touched, &bitmap, leaves).filter(fits).ok_or(Rejected::Roots)?;
        }
        // The candidate does not replace the last snapshot on any failure.
        let audit = self.audit.as_ref().map(|c| c.next(block)).transpose()
            .map_err(|_| Rejected::Sums)?;
        Ok(Prepared { block, verified, audit, outputs, rangeproofs, kernels, accumulator, bitmap, spent, created })
    }

    pub(crate) fn commit(&mut self, candidate: Prepared<'_>) -> Applied {
        let Prepared { block, verified, audit, outputs, rangeproofs, kernels, accumulator, bitmap, spent, created } = candidate;
        #[cfg(not(feature = "gs11"))]
        let _ = block;
        let applied = Applied {
            spent: spent.len(),
            created: created.len(),
        };
        for (commitment, _) in &spent {
            self.unspent.remove(commitment);
        }
        for (commitment, unspent) in &created {
            self.unspent.insert(*commitment, *unspent);
        }
        self.undo.push_back(Undo {
            audit: std::mem::replace(&mut self.audit, audit),
            header: std::mem::replace(&mut self.header, verified.clone()),
            outputs: std::mem::replace(&mut self.outputs, outputs),
            rangeproofs: std::mem::replace(&mut self.rangeproofs, rangeproofs),
            kernels: std::mem::replace(&mut self.kernels, kernels),
            spent,
            created: created.into_iter().map(|(commitment, unspent)| (commitment, unspent.pos)).collect(),
        });
        self.accumulator = accumulator;
        self.bitmap = bitmap;
        #[cfg(feature = "gs11")]
        if self.delta.as_mut().is_some_and(|d| !d.append(block)) {
            // A preparation limit affects only the optional next roll.
            self.delta = None;
        }
        applied
    }

    /// The accumulator after a change, made the way the node makes it: its
    /// accumulator of the bitmap before, rebuilt from the first chunk
    /// touched. For when the chunks kept here do not give the root.
    fn by_the_node(&self, touched: &[u64], bitmap: &Bitmap, leaves: u64) -> Option<Chunks> {
        let mut node = BitmapAccumulator::new();
        node.init(self.bitmap.iter().map(u64::from), pmmr::n_leaves(self.outputs.size())).ok()?;
        if let Some(first) = touched.first() {
            let from = BitmapAccumulator::chunk_start_idx(*first);
            node.apply(touched.iter().copied(), bitmap.iter().map(u64::from).filter(|index| *index >= from), leaves).ok()?;
        }
        let count = pmmr::n_leaves(node.readonly_pmmr().unpruned_size());
        Chunks::of(bitmap, count).filter(|chunks| chunks.root() == node.root())
    }

    /// Lose the accumulator, as a fault in it would: for the test that the
    /// node's own then decides.
    #[cfg(feature = "testkit")]
    pub fn spoil_accumulator(&mut self) {
        self.accumulator = Chunks::default();
    }

    #[cfg(all(test, feature = "testkit"))]
    pub(crate) fn omit_created_for_test(&mut self) -> bool {
        let Some((key, _)) = self.undo.back().and_then(|u| u.created.first()) else { return false };
        self.unspent.remove(key).is_some()
    }

    /// Refuse an inconsistent inverse without changing either live or stored state.
    pub fn undo(&mut self) -> bool {
        self.undo_after(|| Ok(())).unwrap_or(false)
    }

    pub(crate) fn undo_after(&mut self, before: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<bool> {
        let Some(undo) = self.undo.back() else {
            return Ok(false);
        };
        let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidData, "inconsistent block undo");
        if self.header.prev_hash != undo.header.hash()
            || undo.header.height.checked_add(1) != Some(self.header.height)
            || undo.outputs.size() != undo.header.output_mmr_size
            || undo.rangeproofs.size() != undo.header.output_mmr_size
            || undo.kernels.size() != undo.header.kernel_mmr_size
            || undo.rangeproofs.root() != undo.header.range_proof_root
            || undo.kernels.root() != undo.header.kernel_root
        {
            return Err(invalid());
        }
        let mut bitmap = self.bitmap.clone();
        let mut touched = Vec::with_capacity(undo.created.len().saturating_add(undo.spent.len()));
        let mut removed = HashSet::with_capacity(undo.created.len());
        for (commitment, pos) in &undo.created {
            let index = leaf_index(*pos).ok_or_else(invalid)?;
            if self.unspent.get(commitment).map(|u| u.pos) != Some(*pos)
                || *pos < undo.outputs.size() || *pos >= self.outputs.size()
                || !bitmap.contains(index) || !removed.insert(*commitment)
            {
                return Err(invalid());
            }
            bitmap.remove(index);
            touched.push(u64::from(index));
        }
        for (commitment, unspent) in &undo.spent {
            let index = leaf_index(unspent.pos).ok_or_else(invalid)?;
            if unspent.pos >= undo.outputs.size() || bitmap.contains(index)
                || (self.unspent.contains_key(commitment) && !removed.contains(commitment))
            {
                return Err(invalid());
            }
            bitmap.add(index);
            touched.push(u64::from(index));
        }
        touched.sort_unstable();
        touched.dedup();
        let mut accumulator = self.accumulator.clone();
        if !touched.is_empty() {
            accumulator.apply(&touched, &bitmap, pmmr::n_leaves(undo.outputs.size())).ok_or_else(invalid)?;
        }
        if (undo.outputs.root(), accumulator.root()).hash_with_index(undo.outputs.size()) != undo.header.output_root {
            return Err(invalid());
        }
        // Truncation can fail. Keep the old tip and the inverse in that case.
        before()?;
        let undo = self.undo.pop_back().ok_or_else(invalid)?;
        for (commitment, _) in undo.created {
            self.unspent.remove(&commitment);
        }
        self.unspent.extend(undo.spent);
        self.audit = undo.audit;
        self.header = undo.header;
        #[cfg(feature = "gs11")]
        if let Some(delta) = &mut self.delta { delta.rewind(&self.header); }
        self.outputs = undo.outputs;
        self.rangeproofs = undo.rangeproofs;
        self.kernels = undo.kernels;
        self.bitmap = bitmap;
        self.accumulator = accumulator;
        Ok(true)
    }

    /// Forget how to take back all but the last `keep` blocks.
    pub fn forget_before(&mut self, keep: usize) {
        while self.undo.len() > keep {
            self.undo.pop_front();
        }
    }
}
