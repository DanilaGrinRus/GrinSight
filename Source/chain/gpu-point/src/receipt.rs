use bincode::Options;
use risc0_zkvm::{InnerReceipt, Receipt};
use std::io::Cursor;

use super::{VerifiedEndpoint, VerifyError};

const JOURNAL_MAGIC: &[u8; 8] = b"GRINR01\0";
pub(super) const ENDPOINT_LEN: usize = 112;
const GENESIS_OFFSET: usize = JOURNAL_MAGIC.len() + RECURSIVE_IMAGE.len();
const ENDPOINT_OFFSET: usize = GENESIS_OFFSET + ENDPOINT_LEN;
pub(super) const JOURNAL_LEN: usize = ENDPOINT_OFFSET + ENDPOINT_LEN;
pub(super) const MAX_RECEIPT_BYTES: usize = 2 * 1024 * 1024;

// From the HF1 launch kit. These values are pinned in the CPU verifier and
// never supplied by the file, the endpoint server or a local configuration.
pub(super) const RECURSIVE_IMAGE: [u8; 32] = [
    0x8a, 0x6b, 0x79, 0x79, 0xc2, 0xd2, 0x6e, 0x89, 0x1a, 0x41, 0xc7, 0xfe, 0xd2, 0x54, 0xe5, 0x78,
    0x5f, 0x64, 0x21, 0xe2, 0x1c, 0x40, 0x64, 0x96, 0x26, 0x6e, 0x7b, 0x4e, 0x7c, 0x27, 0x7c, 0xf7,
];
const MAINNET_GENESIS: [u8; ENDPOINT_LEN] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0xad, 0xad, 0x0a, 0xec, 0x27, 0x79, 0x7b,
    0x48, 0x84, 0x0a, 0xa9, 0xe0, 0x04, 0x72, 0x01, 0x5c, 0x21, 0xba, 0xea, 0x11, 0x8c, 0xe7, 0xa2,
    0xff, 0x1a, 0x82, 0xc0, 0xf8, 0xf5, 0xbf, 0x82, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00,
    0x56, 0x71, 0xfb, 0x28, 0xc1, 0x50, 0x9e, 0x42, 0x2d, 0x9b, 0x8f, 0x60, 0xce, 0x90, 0xe9, 0xac,
    0x90, 0x41, 0xe3, 0xb9, 0xfe, 0xbd, 0x34, 0xa7, 0x9c, 0x03, 0x04, 0x88, 0x44, 0xed, 0x27, 0x33,
    0xac, 0x5d, 0x5c, 0x6d, 0x7f, 0x50, 0x80, 0xed, 0x92, 0x15, 0x5b, 0x6c, 0x07, 0xb8, 0x52, 0x75,
    0x10, 0x86, 0x21, 0x71, 0x33, 0x79, 0x49, 0x43, 0x58, 0xe7, 0xf4, 0x6b, 0x6e, 0x6a, 0xc1, 0xc5,
];
pub(super) const HF1_ENDPOINT: [u8; ENDPOINT_LEN] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xff, 0xbf, 0x00, 0x00, 0x06, 0xfd, 0xec, 0xa3, 0x72, 0x78,
    0xd6, 0xb5, 0x1c, 0x63, 0x86, 0x71, 0x92, 0x68, 0x2e, 0xf1, 0xd1, 0x37, 0xd2, 0xda, 0x20, 0x7f,
    0x79, 0x8e, 0xd4, 0xa7, 0x43, 0x02, 0xbb, 0xaa, 0x00, 0x02, 0xb8, 0x02, 0x7f, 0x7d, 0x3f, 0x36,
    0x8e, 0x74, 0x08, 0xa1, 0x2e, 0x25, 0xd5, 0x33, 0x47, 0xee, 0xab, 0xf5, 0x1a, 0x5c, 0x4c, 0x1d,
    0x2f, 0x9f, 0x8d, 0x66, 0x3b, 0x12, 0xfb, 0x54, 0x1b, 0x85, 0x2b, 0x3a, 0x20, 0x5f, 0xc2, 0xdb,
    0xb5, 0x51, 0x4a, 0x8b, 0x70, 0xeb, 0x8d, 0x04, 0xe9, 0x05, 0x0e, 0x25, 0x49, 0x87, 0x8f, 0xfe,
    0x58, 0xed, 0xe6, 0x8e, 0x35, 0x77, 0x2e, 0x74, 0xcd, 0xb0, 0x55, 0x9b, 0xa5, 0x24, 0x7f, 0x66,
];

pub(super) fn verify(journal: &[u8], proof: &[u8]) -> Result<VerifiedEndpoint, VerifyError> {
    if proof.len() > MAX_RECEIPT_BYTES {
        return Err(VerifyError::Size);
    }
    let endpoint = check_journal(journal)?;
    let mut reader = Cursor::new(proof);
    let receipt: Receipt = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_RECEIPT_BYTES as u64)
        .deserialize_from(&mut reader)
        .map_err(|_| VerifyError::Encoding)?;
    if reader.position() != proof.len() as u64 {
        return Err(VerifyError::Encoding);
    }
    if !matches!(receipt.inner, InnerReceipt::Succinct(_)) {
        return Err(VerifyError::ReceiptKind);
    }
    if receipt.journal.bytes != journal {
        return Err(VerifyError::ReceiptJournal);
    }
    // The proof system stops on some malformed receipts instead of returning
    // an error: a receipt it cannot read is refused like one it rejects.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| receipt.verify(RECURSIVE_IMAGE)))
        .map_err(|_| VerifyError::Proof)?
        .map_err(|_| VerifyError::Proof)?;
    Ok(endpoint)
}

fn check_journal(journal: &[u8]) -> Result<VerifiedEndpoint, VerifyError> {
    if journal.len() != JOURNAL_LEN || !journal.starts_with(JOURNAL_MAGIC) {
        return Err(VerifyError::Journal);
    }
    if journal[JOURNAL_MAGIC.len()..GENESIS_OFFSET] != RECURSIVE_IMAGE {
        return Err(VerifyError::Image);
    }
    if journal[GENESIS_OFFSET..ENDPOINT_OFFSET] != MAINNET_GENESIS {
        return Err(VerifyError::Genesis);
    }
    let endpoint = VerifiedEndpoint {
        authenticated: journal[ENDPOINT_OFFSET..]
            .try_into()
            .map_err(|_| VerifyError::Journal)?,
    };
    if endpoint.height() == 0 || endpoint.total_work() == 0 {
        return Err(VerifyError::Endpoint);
    }
    Ok(endpoint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_receipt_is_never_accepted_as_a_recursive_proof() {
        use risc0_zkvm::{FakeReceipt, ReceiptClaim};
        let mut journal = [0; JOURNAL_LEN];
        journal[..JOURNAL_MAGIC.len()].copy_from_slice(JOURNAL_MAGIC);
        journal[JOURNAL_MAGIC.len()..GENESIS_OFFSET].copy_from_slice(&RECURSIVE_IMAGE);
        journal[GENESIS_OFFSET..ENDPOINT_OFFSET].copy_from_slice(&MAINNET_GENESIS);
        journal[ENDPOINT_OFFSET..].copy_from_slice(&HF1_ENDPOINT);
        let claim = ReceiptClaim::ok(RECURSIVE_IMAGE, journal.to_vec());
        let fake = Receipt::new(InnerReceipt::Fake(FakeReceipt::new(claim)), journal.to_vec());
        let proof = bincode::DefaultOptions::new().with_fixint_encoding().serialize(&fake).unwrap();
        assert_eq!(verify(&journal, &proof), Err(VerifyError::ReceiptKind));
    }

    #[test]
    fn the_image_and_entire_genesis_are_pinned() {
        let mut journal = [0; JOURNAL_LEN];
        journal[..JOURNAL_MAGIC.len()].copy_from_slice(JOURNAL_MAGIC);
        journal[JOURNAL_MAGIC.len()..GENESIS_OFFSET].copy_from_slice(&RECURSIVE_IMAGE);
        journal[GENESIS_OFFSET..ENDPOINT_OFFSET].copy_from_slice(&MAINNET_GENESIS);
        journal[ENDPOINT_OFFSET..].copy_from_slice(&HF1_ENDPOINT);
        assert_eq!(verify(&journal, &[]), Err(VerifyError::Encoding));

        journal[GENESIS_OFFSET + 111] ^= 1;
        assert_eq!(verify(&journal, &[]), Err(VerifyError::Genesis));
        journal[GENESIS_OFFSET + 111] ^= 1;
        journal[JOURNAL_MAGIC.len()] ^= 1;
        assert_eq!(verify(&journal, &[]), Err(VerifyError::Image));
    }

    #[test]
    #[ignore = "requires the checked genesis-to-40 rehearsal from GPU_POINT_REHEARSAL"]
    fn accepts_the_real_short_receipt_and_rejects_tampering() {
        let fixture = std::env::var_os("GPU_POINT_REHEARSAL").expect("rehearsal path");
        let fixture = std::path::Path::new(&fixture);
        let journal = std::fs::read(fixture.join("final.expected")).expect("rehearsal journal");
        let proof = std::fs::read(fixture.join("final.receipt")).expect("rehearsal receipt");
        let packed = crate::pack(&journal, &proof).expect("pack a real receipt");
        let endpoint = crate::verify(&packed).expect("verify a real receipt from the container");
        assert_eq!(endpoint.height(), 40);
        assert!(!endpoint.is_hf1());

        let mut another_journal = journal.clone();
        another_journal[ENDPOINT_OFFSET + 8] ^= 1;
        assert_eq!(
            verify(&another_journal, &proof),
            Err(VerifyError::ReceiptJournal)
        );

        let options = bincode::DefaultOptions::new().with_fixint_encoding();
        let mut receipt: Receipt = options
            .deserialize(&proof)
            .expect("decode rehearsal receipt");
        let InnerReceipt::Succinct(ref mut inner) = receipt.inner else {
            panic!("rehearsal was not made with the historical recursive image");
        };
        *inner.seal.last_mut().expect("nonempty seal") ^= 1;
        let damaged = options.serialize(&receipt).expect("encode damaged seal");
        assert_eq!(verify(&journal, &damaged), Err(VerifyError::Proof));

        let mut trailing = proof;
        trailing.push(0);
        assert_eq!(verify(&journal, &trailing), Err(VerifyError::Encoding));
    }
}
