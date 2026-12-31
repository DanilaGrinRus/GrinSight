//! One receipt from an untrusted source.
use crate::VerifyError;
use bincode::Options;
use risc0_zkvm::{InnerReceipt, Receipt};
use std::{
    io::Cursor,
    panic::{catch_unwind, AssertUnwindSafe},
};

const MAX_RECEIPT_BYTES: usize = 2 * 1024 * 1024;

/// Decoded, bounded and of the succinct kind. Nothing in it is true before
/// [`Succinct::verify`].
pub struct Succinct(Receipt);

impl Succinct {
    /// RISC Zero panics on some malformed receipts. That is a refusal here.
    pub fn decode(bytes: &[u8]) -> Result<Self, VerifyError> {
        if bytes.len() > MAX_RECEIPT_BYTES {
            return Err(VerifyError::Size);
        }
        catch_unwind(|| decode(bytes)).map_err(|_| VerifyError::Encoding)?.map(Self)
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

fn decode(proof: &[u8]) -> Result<Receipt, VerifyError> {
    // Check the variant (the layout of RISC Zero 3.1 and 3.2) and seal word count before allowing
    // bincode to allocate or enter a recursive receipt variant.
    let prefix = proof.get(..12).ok_or(VerifyError::Encoding)?;
    if prefix[..4] != 1u32.to_le_bytes() {
        return Err(VerifyError::ReceiptKind);
    }
    let words = u64::from_le_bytes(prefix[4..].try_into().expect("seal length"));
    if words == 0 || words > ((proof.len() - 12) / 4) as u64 {
        return Err(VerifyError::Encoding);
    }
    // The bincode 1.3 slice decoder disables its byte limit.
    let mut reader = Cursor::new(proof);
    let receipt: Receipt = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(proof.len() as u64)
        .deserialize_from(&mut reader)
        .map_err(|_| VerifyError::Encoding)?;
    if reader.position() != proof.len() as u64 {
        return Err(VerifyError::Encoding);
    }
    if !matches!(receipt.inner, InnerReceipt::Succinct(_)) {
        return Err(VerifyError::ReceiptKind);
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use risc0_zkvm::{FakeReceipt, ReceiptClaim};

    fn refused(bytes: &[u8]) -> VerifyError {
        Succinct::decode(bytes).err().expect("the receipt was taken")
    }

    #[test]
    fn a_fake_receipt_and_every_other_kind_are_refused() {
        let journal = vec![7; 441];
        let claim = ReceiptClaim::ok([1; 32], journal.clone());
        let fake = Receipt::new(InnerReceipt::Fake(FakeReceipt::new(claim)), journal);
        let mut bytes = bincode::DefaultOptions::new().with_fixint_encoding().serialize(&fake).unwrap();
        assert_eq!(refused(&bytes), VerifyError::ReceiptKind);
        for kind in [0u32, 2, 3, u32::MAX] {
            bytes[..4].copy_from_slice(&kind.to_le_bytes());
            assert_eq!(refused(&bytes), VerifyError::ReceiptKind, "{kind}");
        }
    }

    #[test]
    fn lengths_are_checked_before_anything_is_decoded() {
        assert_eq!(refused(&[]), VerifyError::Encoding);
        assert_eq!(refused(&vec![1; MAX_RECEIPT_BYTES + 1]), VerifyError::Size);
        for words in [0, 3, u64::MAX] {
            let mut bytes = 1u32.to_le_bytes().to_vec();
            bytes.extend(words.to_le_bytes());
            bytes.extend([0; 8]);
            assert_eq!(refused(&bytes), VerifyError::Encoding, "{words}");
        }
    }
}
