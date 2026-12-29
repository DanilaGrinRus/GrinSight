//! Experimental proof of a Mainnet header prefix. Freshness, spendability and
//! the wallet's state are outside this verifier.
#![forbid(unsafe_code)]

pub mod anchor;
mod receipt;
pub mod resume;
pub mod store;
pub mod succinct;

use std::fmt;

pub use receipt::{image_for_height, CUT_HASH, CUT_HEIGHT, CUT_WORK};

/// The active M3 program advertised in GSZKR catalogs.
pub const IMAGE_ID: [u8; 32] = receipt::CUT_HEADER;

const MAGIC: &[u8; 8] = b"GRINGP1\0";
const PREFIX_LEN: usize = MAGIC.len() + receipt::JOURNAL_LEN;

/// A fixed header and journal followed by at most 2 MiB of receipt bytes.
pub const MAX_CONTAINER_BYTES: usize = PREFIX_LEN + receipt::MAX_RECEIPT_BYTES;

/// A Mainnet endpoint authenticated by the pinned recursive verifier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEndpoint {
    authenticated: [u8; receipt::ENDPOINT_LEN],
}

impl VerifiedEndpoint {
    /// Only for bytes taken from the journal of a receipt the caller verified.
    pub fn from_authenticated(authenticated: [u8; receipt::ENDPOINT_LEN]) -> Self {
        Self { authenticated }
    }

    /// The image used to verify this receipt, including historical receipts.
    pub fn image_id(&self) -> [u8; 32] {
        image_for_height(self.height())
    }

    /// The complete authenticated endpoint shared with the M5.1 journal.
    pub fn as_bytes(&self) -> &[u8; receipt::ENDPOINT_LEN] {
        &self.authenticated
    }

    pub fn height(&self) -> u64 {
        u64::from_be_bytes(self.authenticated[0..8].try_into().expect("height field"))
    }

    pub fn header_hash(&self) -> [u8; 32] {
        self.authenticated[8..40]
            .try_into()
            .expect("header hash field")
    }

    pub fn total_work(&self) -> u64 {
        u64::from_be_bytes(self.authenticated[40..48].try_into().expect("work field"))
    }

    pub fn header_root(&self) -> [u8; 32] {
        self.authenticated[48..80]
            .try_into()
            .expect("header root field")
    }

    pub fn context_commitment(&self) -> [u8; 32] {
        self.authenticated[80..112]
            .try_into()
            .expect("context commitment field")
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
            Self::Size => "point receipt exceeds the maximum size",
            Self::Container => "invalid GPU point container",
            Self::Journal => "invalid recursive history journal",
            Self::Image => "the journal names a different verifier",
            Self::Genesis => "the proof does not start at Grin Mainnet genesis",
            Self::Endpoint => "invalid end of the proved history",
            Self::Encoding => "invalid encoded receipt",
            Self::ReceiptKind => "the point requires a succinct receipt",
            Self::ReceiptJournal => "the receipt does not bind this journal",
            Self::Proof => "recursive proof verification failed",
        })
    }
}

impl std::error::Error for VerifyError {}

/// Verify a bounded GPU point container using the CPU verifier.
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

/// Write the portable encoding only after authenticating both its parts.
pub fn pack(journal: &[u8], proof: &[u8]) -> Result<Vec<u8>, VerifyError> {
    receipt::verify(journal, proof)?;
    let mut container = Vec::with_capacity(PREFIX_LEN + proof.len());
    container.extend_from_slice(MAGIC);
    container.extend_from_slice(journal);
    container.extend_from_slice(proof);
    Ok(container)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_tag_and_size_are_required_before_receipt_verification() {
        assert_eq!(verify(MAGIC), Err(VerifyError::Container));
        assert_eq!(verify(&[0; PREFIX_LEN + 1]), Err(VerifyError::Container));
        assert_eq!(
            verify(&vec![0; MAX_CONTAINER_BYTES + 1]),
            Err(VerifyError::Size)
        );
    }
}
