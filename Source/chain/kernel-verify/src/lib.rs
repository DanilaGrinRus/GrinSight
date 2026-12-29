//! Standalone verifier of the kernel receipt. No Grin code and no wallet state.
//!
//! A receipt container is `GRINKP1\0 | journal (250 bytes) | receipt`. The
//! journal is the one of the join program:
//! `GRINKR1\0 | image ID (32) | start state (105) | end state (105)`, where a
//! state is `kernels u64 | MMR root (32) | sum of excesses (33) | hash of the peaks (32)`.
//!
//! `verify` accepts a container only if
//! * the receipt is a succinct receipt of the pinned join program,
//! * the journal names that same program,
//! * the start state is the empty one: no kernels, so the receipt covers
//!   every kernel from the first.
//!
//! What it then says: the kernels of the MMR with this root, in MMR order, all
//! carry valid signatures, and their excesses add up to this sum. It does not
//! say that this MMR belongs to any chain: compare `kernels()` and `root()`
//! with `kernel_mmr_size` and `kernel_root` of a header you trust.
#![forbid(unsafe_code)]

pub mod history;

use bincode::Options;
use blake2::{digest::consts::U32, Blake2b, Digest};
use risc0_zkvm::{InnerReceipt, Receipt};
use std::fmt;

/// The pinned image ID of the join program.
pub const JOIN_IMAGE: [u8; 32] = include!("image.rs");

const STATE: usize = 105;
const JOURNAL: usize = 8 + 32 + 2 * STATE;
const MAX_RECEIPT: usize = 2 * 1024 * 1024;
/// A container is never longer than this.
pub const MAX_CONTAINER_BYTES: usize = 8 + JOURNAL + MAX_RECEIPT;
/// Container plus the outer framing and at most 64 MMR peaks.
pub const MAX_POINT_BYTES: usize = MAX_CONTAINER_BYTES + 13 + 64 * 32;
const PEAKS_DOMAIN: &[u8] = b"GRIN kernel checkpoint v1";

/// Why a container or a point was refused.
#[derive(Debug)]
pub enum VerifyError {
    /// Not the expected layout.
    Format,
    /// The journal names another program than the pinned one.
    Image,
    /// The receipt does not start at the empty state.
    NotFromTheFirstKernel,
    /// The receipt does not verify, or carries another journal.
    Proof(String),
    /// The peaks of a point are not the ones the receipt commits to.
    Peaks,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => out.write_str("not a kernel receipt container"),
            Self::Image => out.write_str("the journal names another program than the pinned one"),
            Self::NotFromTheFirstKernel => {
                out.write_str("the receipt does not start at the first kernel")
            }
            Self::Proof(error) => write!(out, "the receipt does not verify: {error}"),
            Self::Peaks => out.write_str("the peaks are not the ones the receipt commits to"),
        }
    }
}

impl std::error::Error for VerifyError {}

/// The end state of a verified receipt.
#[derive(Clone, Debug)]
pub struct VerifiedKernels([u8; STATE]);

impl VerifiedKernels {
    /// How many kernels the receipt covers, from the first.
    pub fn kernels(&self) -> u64 {
        u64::from_be_bytes(self.0[..8].try_into().expect("8 bytes"))
    }
    /// Root of the kernel MMR over exactly those kernels.
    pub fn root(&self) -> [u8; 32] {
        self.0[8..40].try_into().expect("32 bytes")
    }
    /// Sum of their excesses: a compressed secp256k1 point (02/03 | x).
    pub fn sum(&self) -> [u8; 33] {
        self.0[40..73].try_into().expect("33 bytes")
    }
    /// Hash of the MMR peaks after those kernels.
    pub fn peaks_commitment(&self) -> [u8; 32] {
        self.0[73..].try_into().expect("32 bytes")
    }
}

fn empty_state() -> [u8; STATE] {
    let mut state = [0u8; STATE];
    state[73..].copy_from_slice(&Blake2b::<U32>::digest(PEAKS_DOMAIN));
    state
}

#[cfg(test)]
mod point_maker_042;

// The historical image is not compiled into a production verifier. Neither
// the public API nor the input bytes can choose a program.
#[derive(Clone, Copy)]
enum Program {
    Pinned,
    #[cfg(test)]
    PointMaker042,
}

impl Program {
    fn image(self) -> [u8; 32] {
        match self {
            Self::Pinned => JOIN_IMAGE,
            #[cfg(test)]
            Self::PointMaker042 => point_maker_042::IMAGE,
        }
    }
}

fn image_words(image: [u8; 32]) -> [u32; 8] {
    core::array::from_fn(|i| {
        u32::from_le_bytes(image[4 * i..4 * i + 4].try_into().expect("4 bytes"))
    })
}

/// Verify a receipt container.
pub fn verify(container: &[u8]) -> Result<VerifiedKernels, VerifyError> {
    verify_for(container, Program::Pinned)
}

fn verify_for(container: &[u8], program: Program) -> Result<VerifiedKernels, VerifyError> {
    if container.len() <= 8 + JOURNAL
        || container.len() > MAX_CONTAINER_BYTES
        || &container[..8] != b"GRINKP1\0"
    {
        return Err(VerifyError::Format);
    }
    let (journal, receipt) = container[8..].split_at(JOURNAL);
    if &journal[..8] != b"GRINKR1\0" {
        return Err(VerifyError::Format);
    }
    let image = program.image();
    if journal[8..40] != image {
        return Err(VerifyError::Image);
    }
    if journal[40..40 + STATE] != empty_state() {
        return Err(VerifyError::NotFromTheFirstKernel);
    }
    verify_succinct(receipt, journal, image)?;
    Ok(VerifiedKernels(
        journal[40 + STATE..].try_into().expect("a state"),
    ))
}

// Both M5 and M5.1 supply their locally pinned program here.
fn verify_succinct(raw: &[u8], journal: &[u8], image: [u8; 32]) -> Result<(), VerifyError> {
    if raw.len() < 12 || raw.len() > MAX_RECEIPT {
        return Err(VerifyError::Format);
    }
    // RISC Zero 3.1, fixed-width bincode. Refuse recursive variants before
    // decoding and bound the seal allocation by the actual remaining bytes.
    if raw[..4] != 1u32.to_le_bytes() {
        return Err(VerifyError::Proof("not a succinct receipt".into()));
    }
    let words = u64::from_le_bytes(raw[4..12].try_into().expect("seal length"));
    if words == 0 || words > ((raw.len() - 12) / 4) as u64 {
        return Err(VerifyError::Format);
    }
    std::panic::catch_unwind(|| decode_and_verify(raw, journal, image))
        .map_err(|_| VerifyError::Proof("invalid receipt encoding".into()))?
}

fn decode_and_verify(raw: &[u8], journal: &[u8], image: [u8; 32]) -> Result<(), VerifyError> {
    // bincode 1.3 disables its limit when decoding a slice. As in the M3
    // verifier, enforce the byte budget through a cursor and require EOF.
    let mut input = std::io::Cursor::new(raw);
    let receipt: Receipt = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(raw.len() as u64)
        .deserialize_from(&mut input)
        .map_err(|error| VerifyError::Proof(error.to_string()))?;
    if input.position() != input.get_ref().len() as u64 {
        return Err(VerifyError::Format);
    }
    if !matches!(receipt.inner, InnerReceipt::Succinct(_)) {
        return Err(VerifyError::Proof("not a succinct receipt".into()));
    }
    if receipt.journal.bytes != journal {
        return Err(VerifyError::Proof(
            "the receipt carries another journal".into(),
        ));
    }
    receipt
        .verify(image_words(image))
        .map_err(|error| VerifyError::Proof(error.to_string()))
}

/// A verified receipt with the peaks of the kernel MMR it ends at.
#[derive(Clone, Debug)]
pub struct KernelPoint {
    /// The verified end state.
    pub kernels: VerifiedKernels,
    /// Peaks of the kernel MMR after those kernels, left to right.
    pub peaks: Vec<[u8; 32]>,
}

/// Verify a kernel point file: `GRINKPT1 | length u32 | container | peaks u8 | peaks`.
pub fn open_point(bytes: &[u8]) -> Result<KernelPoint, VerifyError> {
    open_point_for(bytes, Program::Pinned)
}

fn open_point_for(bytes: &[u8], program: Program) -> Result<KernelPoint, VerifyError> {
    if bytes.len() > MAX_POINT_BYTES || bytes.len() < 12 || &bytes[..8] != b"GRINKPT1" {
        return Err(VerifyError::Format);
    }
    let length = u32::from_be_bytes(bytes[8..12].try_into().expect("4 bytes")) as usize;
    let rest = &bytes[12..];
    if length > rest.len() {
        return Err(VerifyError::Format);
    }
    let (container, tail) = rest.split_at(length);
    let kernels = verify_for(container, program)?;
    let (&count, peak_bytes) = tail.split_first().ok_or(VerifyError::Format)?;
    if peak_bytes.len() != 32 * usize::from(count)
        || u32::from(count) != kernels.kernels().count_ones()
    {
        return Err(VerifyError::Peaks);
    }
    let mut hasher = Blake2b::<U32>::new();
    hasher.update(PEAKS_DOMAIN);
    hasher.update(peak_bytes);
    if hasher.finalize()[..] != kernels.peaks_commitment() {
        return Err(VerifyError::Peaks);
    }
    let peaks = peak_bytes
        .chunks_exact(32)
        .map(|peak| peak.try_into().expect("32 bytes"))
        .collect();
    Ok(KernelPoint { kernels, peaks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use risc0_zkvm::{FakeReceipt, ReceiptClaim};

    const POINT: &[u8] =
        include_bytes!("../../base-point/tests/data/GrinSight-Mainnet-4149868.gskpoint");

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn checked_release_and_pinned_program() {
        let point = open_point(POINT).unwrap();
        assert_eq!(POINT.len(), 224_349);
        assert_eq!(
            hex(&JOIN_IMAGE),
            "c3f405d060510ae6edef2f804c67393a397aff24cdad36c5365749ab4a26a956"
        );
        assert_eq!(point.peaks.len(), 11);
        assert_eq!(point.kernels.kernels(), 6_487_074);
        assert_eq!(
            hex(&point.kernels.root()),
            "04ac9f955977c75d008989164033fb6e237a0052118fd6df36f3b5bd0bed9c5a"
        );
        assert_eq!(
            hex(&point.kernels.sum()),
            "02f2df158715447c25749847e2088b7ae9b32abed786d323c3fa12f2e6baddbad6"
        );
    }

    #[test]
    fn reject_foreign_program_nonempty_origin_and_fake_receipt() {
        let mut prefix = POINT[12..12 + 8 + JOURNAL].to_vec();
        let journal = prefix[8..].to_vec();
        let claim = ReceiptClaim::ok(image_words(JOIN_IMAGE), journal.clone());
        let fake = Receipt::new(InnerReceipt::Fake(FakeReceipt::new(claim)), journal);
        prefix.extend(
            bincode::DefaultOptions::new()
                .with_fixint_encoding()
                .serialize(&fake)
                .unwrap(),
        );
        assert!(
            matches!(verify(&prefix), Err(VerifyError::Proof(s)) if s.contains("not a succinct"))
        );
        prefix[8 + 8] ^= 1;
        assert!(matches!(verify(&prefix), Err(VerifyError::Image)));
        prefix[8 + 8] ^= 1;
        prefix[8 + 40] ^= 1;
        assert!(matches!(
            verify(&prefix),
            Err(VerifyError::NotFromTheFirstKernel)
        ));
    }

    #[test]
    fn both_receipts_reject_recursive_variants_and_impossible_seals() {
        let mut proof = [0u8; 16];
        for image in [JOIN_IMAGE, history::IMAGE] {
            for kind in [0u32, 2, 3, u32::MAX] {
                proof[..4].copy_from_slice(&kind.to_le_bytes());
                assert!(matches!(
                    verify_succinct(&proof, &[], image),
                    Err(VerifyError::Proof(message)) if message.contains("not a succinct")
                ));
            }
            proof[..4].copy_from_slice(&1u32.to_le_bytes());
            for words in [0u64, 2, u64::MAX] {
                proof[4..12].copy_from_slice(&words.to_le_bytes());
                assert!(matches!(
                    verify_succinct(&proof, &[], image),
                    Err(VerifyError::Format)
                ));
            }
        }
    }

    #[test]
    fn reject_changed_proof_peaks_and_trailing_or_oversized_bytes() {
        let length = u32::from_be_bytes(POINT[8..12].try_into().unwrap()) as usize;
        let container = &POINT[12..12 + length];
        let options = bincode::DefaultOptions::new().with_fixint_encoding();
        let mut receipt: Receipt = options.deserialize(&container[8 + JOURNAL..]).unwrap();
        let InnerReceipt::Succinct(ref mut inner) = receipt.inner else {
            panic!("invalid fixture")
        };
        *inner.seal.last_mut().unwrap() ^= 1;
        let mut changed = container[..8 + JOURNAL].to_vec();
        changed.extend(options.serialize(&receipt).unwrap());
        assert!(matches!(verify(&changed), Err(VerifyError::Proof(_))));
        let mut trailing = container.to_vec();
        trailing.push(1);
        assert!(verify(&trailing).is_err());
        let mut changed = POINT.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        assert!(matches!(open_point(&changed), Err(VerifyError::Peaks)));
        let mut trailing = POINT.to_vec();
        trailing.push(1);
        assert!(open_point(&trailing).is_err());
        trailing.resize(MAX_POINT_BYTES + 1, 0);
        assert!(matches!(open_point(&trailing), Err(VerifyError::Format)));
    }
}
