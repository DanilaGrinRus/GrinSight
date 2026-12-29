//! One receipt from an untrusted source.
use crate::{receipt, VerifyError};
use risc0_zkvm::Receipt;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Decoded, bounded and of the succinct kind. Nothing in it is true before
/// [`Succinct::verify`].
pub struct Succinct(Receipt);

impl Succinct {
    /// RISC Zero panics on some malformed receipts. That is a refusal here.
    pub fn decode(bytes: &[u8]) -> Result<Self, VerifyError> {
        if bytes.len() > receipt::MAX_RECEIPT_BYTES {
            return Err(VerifyError::Size);
        }
        catch_unwind(|| receipt::decode(bytes)).map_err(|_| VerifyError::Encoding)?.map(Self)
    }

    pub fn journal(&self) -> &[u8] {
        &self.0.journal.bytes
    }

    pub fn verify(&self, image: [u8; 32]) -> Result<(), VerifyError> {
        catch_unwind(AssertUnwindSafe(|| self.0.verify(image)))
            .map_err(|_| VerifyError::Proof)?
            .map_err(|_| VerifyError::Proof)
    }
}
