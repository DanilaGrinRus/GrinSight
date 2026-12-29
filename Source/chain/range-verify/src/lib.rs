//! Standalone verifier of a range proof receipt. No Grin code in it.
//!
//! A receipt container is `GRINRC1\0` (join) or `GRINRC2\0` (transition),
//! followed by the 328-byte journal and its receipt. A point file is a
//! container with the output peaks and the bitmap of unspent leaves next to it (`open_point`). A valid
//! one says: walking the output MMR from its first leaf to leaf number
//! `leaves`, every output marked unspent has a valid range proof, and the
//! walk ends with these three roots. `matches_header` then compares them with
//! what a Grin header names; the header itself has to come from somewhere
//! trusted, such as the header receipt.
#![forbid(unsafe_code)]

use bincode::Options;
use blake2::{digest::consts::U32, Blake2b, Digest};
use risc0_zkvm::{InnerReceipt, Receipt};
use std::fmt;

/// Original join program for GRINRPT1.
pub const JOIN_IMAGE: [u8; 32] = include!("image.rs");

/// Recursive transition program for GRINRPT2.
pub const TRANSITION_IMAGE: [u8; 32] = [
    0xdf, 0x6f, 0x25, 0x6b, 0x47, 0x51, 0x96, 0xaa, 0xf0, 0xbb, 0x4d, 0x37, 0xfd, 0x0c, 0x79, 0x4a,
    0x6a, 0xf7, 0x97, 0x9f, 0x9e, 0xa5, 0xe0, 0x29, 0xa0, 0xc8, 0xea, 0xe6, 0xdf, 0xdd, 0x16, 0x8f,
];

/// M6 file format, independent of the transport version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PointVersion {
    V1 = 1,
    V2 = 2,
}

impl PointVersion {
    fn container_tag(self) -> &'static [u8; 8] {
        match self {
            Self::V1 => b"GRINRC1\0",
            Self::V2 => b"GRINRC2\0",
        }
    }

    fn journal_tag(self) -> &'static [u8; 8] {
        match self {
            Self::V1 => b"GRINRR1\0",
            Self::V2 => b"GRINRT1\0",
        }
    }

    pub fn image_id(self) -> [u8; 32] {
        match self {
            Self::V1 => JOIN_IMAGE,
            Self::V2 => TRANSITION_IMAGE,
        }
    }
}

const STATE: usize = 144;
const JOURNAL: usize = 8 + 32 + 2 * STATE;
const MAX_RECEIPT: usize = 2 * 1024 * 1024;
/// Largest container this verifier reads.
pub const MAX_CONTAINER_BYTES: usize = 8 + JOURNAL + MAX_RECEIPT;
const MAX_BODY: usize = 160 + 3 * 64 * 32;
const MAX_BITMAP: usize = 16 * 1024 * 1024;
/// Resource ceiling, independent of any peer-provided length.
pub const MAX_POINT_BYTES: usize = 16 + MAX_CONTAINER_BYTES + MAX_BODY + MAX_BITMAP;
const STATE_DOMAIN: &[u8] = b"GRIN range proof checkpoint v1";
/// Body of the state before the first leaf: four zero counts and an empty chunk.
const EMPTY_BODY: [u8; 8 + 8 + 8 + 8 + 128] = [0; 160];

#[derive(Debug)]
pub enum VerifyError {
    Format,
    Image,
    NotFromTheFirstLeaf,
    Proof(String),
    /// The state body or the bitmap of a point file is not what the receipt commits to.
    Parts(&'static str),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => out.write_str("not a range proof receipt container"),
            Self::Image => out.write_str("the journal names another program than the pinned one"),
            Self::NotFromTheFirstLeaf => {
                out.write_str("the receipt does not start at the first leaf")
            }
            Self::Proof(error) => write!(out, "the receipt does not verify: {error}"),
            Self::Parts(what) => write!(out, "range proof point: {what}"),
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

/// The end state of a verified receipt.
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
    pub fn matches_header(
        &self,
        output_mmr_size: u64,
        output_root: &[u8; 32],
        range_proof_root: &[u8; 32],
    ) -> bool {
        self.output_mmr_size() == output_mmr_size
            && self.output_root() == *output_root
            && self.range_proof_root() == *range_proof_root
    }
}

fn empty_state() -> [u8; STATE] {
    let mut state = [0u8; STATE];
    state[112..].copy_from_slice(&hash(&[STATE_DOMAIN, &EMPTY_BODY]));
    state
}

fn image_words(image: [u8; 32]) -> [u32; 8] {
    core::array::from_fn(|i| {
        u32::from_le_bytes(image[4 * i..4 * i + 4].try_into().expect("4 bytes"))
    })
}

/// Verify a bare receipt. Its container tag is the outermost format here.
pub fn verify(container: &[u8]) -> Result<VerifiedOutputs, VerifyError> {
    let version = match container.get(..8).ok_or(VerifyError::Format)? {
        b"GRINRC1\0" => PointVersion::V1,
        b"GRINRC2\0" => PointVersion::V2,
        _ => return Err(VerifyError::Format),
    };
    verify_for(container, version)
}

fn verify_for(container: &[u8], version: PointVersion) -> Result<VerifiedOutputs, VerifyError> {
    if container.len() <= 8 + JOURNAL
        || container.len() > MAX_CONTAINER_BYTES
        || &container[..8] != version.container_tag()
    {
        return Err(VerifyError::Format);
    }
    let (journal, receipt) = container[8..].split_at(JOURNAL);
    if &journal[..8] != version.journal_tag() {
        return Err(VerifyError::Format);
    }
    let image = version.image_id();
    if journal[8..40] != image {
        return Err(VerifyError::Image);
    }
    if journal[40..40 + STATE] != empty_state() {
        return Err(VerifyError::NotFromTheFirstLeaf);
    }
    let end = VerifiedOutputs(
        journal[40 + STATE..]
            .try_into()
            .map_err(|_| VerifyError::Format)?,
    );
    if end.leaves() == 0 || end.leaves() > 8 * MAX_BITMAP as u64 || end.unspent() > end.leaves() {
        return Err(VerifyError::Parts("unsupported leaf or unspent count"));
    }

    // In the pinned bincode layout Receipt starts with InnerReceipt (u32)
    // then the succinct seal (Vec<u32>). Reject composite / nested receipts
    // and impossible lengths before invoking any generic deserializer.
    let mut fields = Reader(receipt);
    if fields.take(4)? != 1u32.to_le_bytes() {
        return Err(VerifyError::Proof("not a succinct receipt".into()));
    }
    let words = u64::from_le_bytes(
        fields
            .take(8)?
            .try_into()
            .map_err(|_| VerifyError::Format)?,
    );
    if words == 0 || words > (fields.0.len() / 4) as u64 {
        return Err(VerifyError::Format);
    }
    std::panic::catch_unwind(|| -> Result<(), VerifyError> {
        // bincode v1 disables the configured limit on slices. Read from a
        // cursor and explicitly check that no byte was left behind.
        let mut stream = std::io::Cursor::new(receipt);
        let decoded: Receipt = bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .with_limit(receipt.len() as u64)
            .deserialize_from(&mut stream)
            .map_err(|_| VerifyError::Format)?;
        if stream.position() != receipt.len() as u64
            || !matches!(decoded.inner, InnerReceipt::Succinct(_))
        {
            return Err(VerifyError::Format);
        }
        if decoded.journal.bytes != journal {
            return Err(VerifyError::Proof(
                "the receipt carries another journal".into(),
            ));
        }
        decoded
            .verify(image_words(image))
            .map_err(|_| VerifyError::Proof("verification failed".into()))
    })
    .map_err(|_| VerifyError::Proof("invalid receipt encoding".into()))??;
    Ok(end)
}

/// A complete point. Fields are private so successful verification cannot be
/// detached from its bitmap or replaced by a partially decoded state.
#[derive(Clone, Debug)]
pub struct RangeProofPoint {
    version: PointVersion,
    outputs: VerifiedOutputs,
    bitmap: Vec<u8>,
    peaks: VerifiedPeaks,
}

/// Both frontiers authenticated by the same receipt and state commitment.
/// Distinct fields preserve tree identity and their order is left to right.
#[derive(Clone, Debug)]
struct VerifiedPeaks {
    outputs: Vec<[u8; 32]>,
    proofs: Vec<[u8; 32]>,
}

impl RangeProofPoint {
    /// Version authenticated by the matching tags, program and receipt.
    pub fn version(&self) -> PointVersion {
        self.version
    }

    /// Exact MSB-first bitmap checked against the authenticated state.
    pub fn bitmap(&self) -> &[u8] {
        &self.bitmap
    }

    /// Commitment verified against the pinned program.
    pub fn outputs(&self) -> &VerifiedOutputs {
        &self.outputs
    }

    /// Output PMMR peaks before combination with the bitmap root.
    pub fn output_peaks(&self) -> &[[u8; 32]] {
        &self.peaks.outputs
    }

    /// Range proof PMMR peaks for exactly the same leaves as the outputs.
    pub fn proof_peaks(&self) -> &[[u8; 32]] {
        &self.peaks.proofs
    }

    /// Whether this zero-based leaf was unspent at the point.
    pub fn covers(&self, leaf: u64) -> bool {
        leaf < self.outputs.leaves() && self.bitmap[(leaf / 8) as usize] & (0x80 >> (leaf % 8)) != 0
    }
}

/// The outputs named by the journal of another receipt, with the same parts a
/// point file has.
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
        if outputs.leaves() == 0 || bitmap.len() > MAX_BITMAP {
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

    fn field(&mut self, limit: usize) -> Result<&'a [u8], VerifyError> {
        let len =
            u32::from_be_bytes(self.take(4)?.try_into().map_err(|_| VerifyError::Format)?) as usize;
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

/// Verify a GRINRPT1 or GRINRPT2 point. Only the outer point tag selects
/// the allowed inner tags and image, even when a container is valid alone.
pub fn open_point(bytes: &[u8]) -> Result<RangeProofPoint, VerifyError> {
    let mut reader = Reader(bytes);
    if bytes.len() > MAX_POINT_BYTES {
        return Err(VerifyError::Format);
    }
    let version = match reader.take(8)? {
        b"GRINRPT1" => PointVersion::V1,
        b"GRINRPT2" => PointVersion::V2,
        _ => return Err(VerifyError::Format),
    };
    let container = reader.field(MAX_CONTAINER_BYTES)?;
    let body = reader.field(MAX_BODY)?;
    let bitmap = reader.0;
    if bitmap.len() > MAX_BITMAP {
        return Err(VerifyError::Format);
    }
    let outputs = verify_for(container, version)?;
    let peaks = check_parts(&outputs, body, bitmap)?;
    Ok(RangeProofPoint {
        version,
        outputs,
        bitmap: bitmap.to_vec(),
        peaks,
    })
}

#[cfg(test)]
mod tests;
