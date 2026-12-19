//! Standalone verifier of the ZK history proof of the Grin header chain
//! (grin-rfcs#96).
//!
//! A receipt proves that the pinned header verification program checked
//! every Grin Mainnet header from genesis to an endpoint. This crate checks
//! such a receipt (§6 of the RFC) and, with the `context` feature, the
//! context that lets a client continue validation after the endpoint (§4).
//!
//! It has no wallet state, no network access and no configuration. The image
//! IDs, cutover and genesis endpoint are compiled in.
#![forbid(unsafe_code)]

#[cfg(feature = "context")]
pub mod context;
mod receipt;

use std::fmt;

const MAGIC: &[u8; 8] = b"GRINGP1\0";
const PREFIX_LEN: usize = MAGIC.len() + receipt::JOURNAL_LEN;

/// A receipt container: tag, 264-byte journal, at most 2 MiB of receipt.
pub const MAX_CONTAINER_BYTES: usize = PREFIX_LEN + receipt::MAX_RECEIPT_BYTES;

pub use receipt::{image_for_height, CUT_HASH, CUT_HEIGHT, CUT_WORK};

/// The active M3 program advertised in GSZKR catalogs.
pub const IMAGE_ID: [u8; 32] = receipt::CUT_HEADER;

/// A Mainnet endpoint authenticated by the pinned program.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEndpoint {
    authenticated: [u8; receipt::ENDPOINT_LEN],
}

impl VerifiedEndpoint {
    /// The image used to verify this receipt, including historical receipts.
    pub fn image_id(&self) -> [u8; 32] {
        image_for_height(self.height())
    }

    pub fn height(&self) -> u64 {
        u64::from_be_bytes(self.authenticated[0..8].try_into().expect("height field"))
    }

    pub fn header_hash(&self) -> [u8; 32] {
        self.authenticated[8..40].try_into().expect("header hash field")
    }

    pub fn total_work(&self) -> u64 {
        u64::from_be_bytes(self.authenticated[40..48].try_into().expect("work field"))
    }

    pub fn header_root(&self) -> [u8; 32] {
        self.authenticated[48..80].try_into().expect("header root field")
    }

    pub fn context_commitment(&self) -> [u8; 32] {
        self.authenticated[80..112].try_into().expect("context commitment field")
    }

    /// The 112 authenticated bytes, as in the journal.
    pub fn as_bytes(&self) -> &[u8; receipt::ENDPOINT_LEN] {
        &self.authenticated
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerifyError {
    Size,
    Container,
    Journal,
    Image,
    Genesis,
    Endpoint,
    Encoding,
    ReceiptKind,
    ReceiptJournal,
    Proof,
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Size => "receipt exceeds the maximum size",
            Self::Container => "invalid receipt container",
            Self::Journal => "invalid journal",
            Self::Image => "the journal names a different program",
            Self::Genesis => "the proof does not start at Grin Mainnet genesis",
            Self::Endpoint => "invalid endpoint",
            Self::Encoding => "invalid receipt encoding",
            Self::ReceiptKind => "a succinct receipt is required",
            Self::ReceiptJournal => "the receipt does not bind this journal",
            Self::Proof => "proof verification failed",
        })
    }
}

impl std::error::Error for VerifyError {}

/// Verify a receipt container (`GRINGP1`), §6 checks 1–9 of the RFC.
pub fn verify(container: &[u8]) -> Result<VerifiedEndpoint, VerifyError> {
    if container.len() > MAX_CONTAINER_BYTES {
        return Err(VerifyError::Size);
    }
    if container.len() <= PREFIX_LEN || !container.starts_with(MAGIC) {
        return Err(VerifyError::Container);
    }
    let (journal, proof) = container[MAGIC.len()..].split_at(receipt::JOURNAL_LEN);
    receipt::verify(journal, proof)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_tag_and_size_are_checked_before_the_receipt() {
        assert_eq!(verify(MAGIC), Err(VerifyError::Container));
        assert_eq!(verify(&[0; PREFIX_LEN + 1]), Err(VerifyError::Container));
        assert_eq!(verify(&vec![0; MAX_CONTAINER_BYTES + 1]), Err(VerifyError::Size));
    }
}
