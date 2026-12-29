//! The outputs at the block of a point. No Grin code in it, and no proof: the
//! state comes from the journal of a receipt the caller has verified.
//!
//! The state commits to the walk over the output MMR from its first leaf to
//! leaf number `leaves`, in which every output marked unspent had a valid range
//! proof. Here the peaks and the bitmap that came next to the receipt are
//! compared with it.
#![forbid(unsafe_code)]

use blake2::{digest::consts::U32, Blake2b, Digest};
use std::fmt;

const STATE: usize = 144;
const MAX_BODY: usize = 160 + 3 * 64 * 32;
const MAX_BITMAP: usize = 16 * 1024 * 1024;
const STATE_DOMAIN: &[u8] = b"GRIN range proof checkpoint v1";

#[derive(Debug)]
pub enum VerifyError {
    Format,
    /// The state body or the bitmap is not what the receipt commits to.
    Parts(&'static str),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => out.write_str("the outputs of the point have another form"),
            Self::Parts(what) => write!(out, "outputs of the point: {what}"),
        }
    }
}

impl std::error::Error for VerifyError {}

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Blake2b::<U32>::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// The state a verified receipt names.
#[derive(Clone, Debug)]
pub struct VerifiedOutputs([u8; STATE]);

impl VerifiedOutputs {
    /// Leaves of the output MMR the walk covers, from the first.
    pub fn leaves(&self) -> u64 {
        u64::from_be_bytes(self.0[..8].try_into().expect("8 bytes"))
    }
    /// The same as an MMR size, which is what a header names.
    pub fn output_mmr_size(&self) -> u64 {
        2 * self.leaves() - u64::from(self.leaves().count_ones())
    }
    /// Root of the output MMR.
    pub fn output_pmmr_root(&self) -> [u8; 32] {
        self.0[8..40].try_into().expect("32 bytes")
    }
    /// Root of the range proof MMR: `range_proof_root` of a header.
    pub fn range_proof_root(&self) -> [u8; 32] {
        self.0[40..72].try_into().expect("32 bytes")
    }
    /// Root of the bitmap of unspent outputs.
    pub fn bitmap_root(&self) -> [u8; 32] {
        self.0[72..104].try_into().expect("32 bytes")
    }
    /// Unspent outputs, each with a checked range proof.
    pub fn unspent(&self) -> u64 {
        u64::from_be_bytes(self.0[104..112].try_into().expect("8 bytes"))
    }
    /// `output_root` as a header of version 3 or later names it.
    pub fn output_root(&self) -> [u8; 32] {
        hash(&[
            &self.output_mmr_size().to_be_bytes(),
            &self.output_pmmr_root(),
            &self.bitmap_root(),
        ])
    }
    /// Whether this is the state of a header (version 3 or later) with these three fields.
    pub fn matches_header(&self, output_mmr_size: u64, output_root: &[u8; 32], range_proof_root: &[u8; 32]) -> bool {
        self.output_mmr_size() == output_mmr_size
            && self.output_root() == *output_root
            && self.range_proof_root() == *range_proof_root
    }
}

/// Both frontiers authenticated by the same receipt and state commitment.
/// Distinct fields preserve tree identity and their order is left to right.
#[derive(Clone, Debug)]
struct VerifiedPeaks {
    outputs: Vec<[u8; 32]>,
    proofs: Vec<[u8; 32]>,
}

/// The outputs of a point. The fields are private, so a state cannot part from
/// its bitmap.
#[derive(Clone, Debug)]
pub struct Continuation {
    outputs: VerifiedOutputs,
    bitmap: Vec<u8>,
    peaks: VerifiedPeaks,
}

impl Continuation {
    /// `state` only from the journal of a receipt the caller verified.
    pub fn from_authenticated(state: [u8; STATE], body: &[u8], bitmap: &[u8]) -> Result<Self, VerifyError> {
        let outputs = VerifiedOutputs(state);
        if outputs.leaves() == 0 || outputs.unspent() > outputs.leaves() || bitmap.len() > MAX_BITMAP {
            return Err(VerifyError::Format);
        }
        let peaks = check_parts(&outputs, body, bitmap)?;
        Ok(Self { outputs, bitmap: bitmap.to_vec(), peaks })
    }

    pub fn outputs(&self) -> &VerifiedOutputs {
        &self.outputs
    }

    /// MSB-first, checked against the state.
    pub fn bitmap(&self) -> &[u8] {
        &self.bitmap
    }

    /// Whether this zero-based leaf was unspent at the point.
    pub fn covers(&self, leaf: u64) -> bool {
        leaf < self.outputs.leaves() && self.bitmap[(leaf / 8) as usize] & (0x80 >> (leaf % 8)) != 0
    }

    /// Output PMMR peaks before combination with the bitmap root.
    pub fn output_peaks(&self) -> &[[u8; 32]] {
        &self.peaks.outputs
    }

    /// Range proof PMMR peaks for the same leaves.
    pub fn proof_peaks(&self) -> &[[u8; 32]] {
        &self.peaks.proofs
    }
}

/// Peaks of an MMR as leaves are appended to it.
struct Peaks {
    leaves: u64,
    peaks: Vec<[u8; 32]>,
}

impl Peaks {
    fn nodes(leaves: u64) -> u64 {
        2 * leaves - u64::from(leaves.count_ones())
    }

    fn push(&mut self, data: &[u8]) {
        let mut position = Self::nodes(self.leaves);
        let mut node = hash(&[&position.to_be_bytes(), data]);
        let mut pending = self.leaves;
        while pending & 1 == 1 {
            position += 1;
            let left = self.peaks.pop().expect("a peak for every set bit");
            node = hash(&[&position.to_be_bytes(), &left, &node]);
            pending >>= 1;
        }
        self.peaks.push(node);
        self.leaves += 1;
    }

    fn root(&self) -> [u8; 32] {
        let Some((last, left)) = self.peaks.split_last() else {
            return [0; 32];
        };
        let size = Self::nodes(self.leaves).to_be_bytes();
        left.iter()
            .rev()
            .fold(*last, |right, peak| hash(&[&size, peak, &right]))
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], VerifyError> {
        let (bytes, rest) = self.0.split_at_checked(len).ok_or(VerifyError::Format)?;
        self.0 = rest;
        Ok(bytes)
    }

    #[cfg(test)]
    fn field(&mut self, limit: usize) -> Result<&'a [u8], VerifyError> {
        let len = u32::from_be_bytes(self.take(4)?.try_into().map_err(|_| VerifyError::Format)?) as usize;
        if len > limit {
            return Err(VerifyError::Format);
        }
        self.take(len)
    }

    fn count(&mut self) -> Result<u64, VerifyError> {
        Ok(u64::from_be_bytes(
            self.take(8)?.try_into().map_err(|_| VerifyError::Format)?,
        ))
    }

    fn peaks(&mut self, leaves: u64) -> Result<Peaks, VerifyError> {
        let bytes = self.take(32 * leaves.count_ones() as usize)?;
        let peaks = bytes
            .chunks_exact(32)
            .map(|b| b.try_into().expect("32 bytes"))
            .collect();
        Ok(Peaks { leaves, peaks })
    }
}

// rangeproof-core::State::body retains *complete* chunks only up to the
// last nonempty one, then a deferred count and a zero-padded partial chunk.
// Reconstruct them from the bitmap rather than trusting the state digest.
fn check_parts(
    state: &VerifiedOutputs,
    body: &[u8],
    bitmap: &[u8],
) -> Result<VerifiedPeaks, VerifyError> {
    let leaves = state.leaves();
    if leaves > 8 * MAX_BITMAP as u64
        || bitmap.len() as u64 != leaves.div_ceil(8)
        || (!leaves.is_multiple_of(8) && bitmap[bitmap.len() - 1] & (0xff >> (leaves % 8)) != 0)
    {
        return Err(VerifyError::Parts("bitmap length or padding"));
    }
    if body.len() > MAX_BODY || hash(&[STATE_DOMAIN, body]) != state.0[112..] {
        return Err(VerifyError::Parts("state commitment"));
    }
    let mut input = Reader(body);
    if input.count()? != leaves || input.count()? != state.unspent() {
        return Err(VerifyError::Parts("state counts"));
    }
    let outputs = input.peaks(leaves)?;
    if outputs.root() != state.output_pmmr_root() {
        return Err(VerifyError::Parts("output peaks"));
    }
    let proofs = input.peaks(leaves)?;
    if proofs.root() != state.range_proof_root() {
        return Err(VerifyError::Parts("range proof peaks"));
    }
    let set: u64 = bitmap.iter().map(|byte| u64::from(byte.count_ones())).sum();
    if set != state.unspent() {
        return Err(VerifyError::Parts("unspent count"));
    }
    // ceil(leaves/8) can be a multiple of 128 even with a partial chunk.
    let (whole, rest) = bitmap.split_at((leaves / 1024) as usize * 128);
    let mut partial = [0u8; 128];
    partial[..rest.len()].copy_from_slice(rest);
    let deferred = whole
        .rchunks_exact(128)
        .take_while(|chunk| chunk.iter().all(|b| *b == 0))
        .count();
    let mut chunks = Peaks {
        leaves: 0,
        peaks: Vec::new(),
    };
    for chunk in whole.chunks_exact(128).take(whole.len() / 128 - deferred) {
        chunks.push(chunk);
    }
    if input.count()? != chunks.leaves
        || input.peaks(chunks.leaves)?.peaks != chunks.peaks
        || input.count()? != deferred as u64
        || input.take(128)? != partial
        || !input.0.is_empty()
    {
        return Err(VerifyError::Parts("bitmap continuation"));
    }
    if partial != [0; 128] {
        for _ in 0..deferred {
            chunks.push(&[0; 128]);
        }
        chunks.push(&partial);
    }
    if chunks.root() != state.bitmap_root() {
        return Err(VerifyError::Parts("bitmap root"));
    }
    Ok(VerifiedPeaks {
        outputs: outputs.peaks,
        proofs: proofs.peaks,
    })
}

#[cfg(test)]
mod tests;
