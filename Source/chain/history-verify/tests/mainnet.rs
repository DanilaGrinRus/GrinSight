//! The real Mainnet point at height 4 134 220, and every way of damaging it.
#![cfg(feature = "context")]

use grin_history_verify::{context::{PointError, VerifiedPoint}, verify, VerifyError};

const POINT: &[u8] = include_bytes!("data/GrinSight-Mainnet-4134220.gsz");

// Layout of a point: "GRINPT1\0" | len u32 | container | context.
// Container: "GRINGP1\0" | journal (264) | receipt.
// Journal: "GRINR01\0" | image (32) | genesis endpoint (112) | endpoint (112).
const CONTAINER: usize = 12;
const JOURNAL: usize = CONTAINER + 8;
const IMAGE: usize = JOURNAL + 8;
const GENESIS: usize = IMAGE + 32;
const ENDPOINT: usize = GENESIS + 112;
const RECEIPT: usize = ENDPOINT + 112;

fn container_len() -> usize {
    u32::from_be_bytes(POINT[8..12].try_into().unwrap()) as usize
}

fn container() -> &'static [u8] {
    &POINT[CONTAINER..CONTAINER + container_len()]
}

fn flipped(at: usize) -> Vec<u8> {
    let mut b = POINT.to_vec();
    b[at] ^= 1;
    b
}

fn proof_error(bytes: &[u8]) -> Option<VerifyError> {
    match VerifiedPoint::open(bytes) {
        Err(PointError::Proof(e)) => Some(e),
        _ => None,
    }
}

#[test]
fn the_real_point_is_accepted_with_its_endpoint() {
    let point = VerifiedPoint::open(POINT).expect("real mainnet point");
    let e = point.endpoint();
    assert_eq!(e.height(), 4_134_220);
    assert_eq!(e.total_work(), 2_379_604_204_609_307);
    let hash: String = e.header_hash().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hash, "000210900ccc555f91b593d23bf0dde0188ca31571280b3b996d680dc2fac3fb");
    assert_eq!(point.tip().height, 4_134_220);
    // The bare receipt gives the same endpoint.
    assert_eq!(&verify(container()).expect("bare receipt"), e);
}

#[test]
fn each_journal_field_is_bound() {
    assert_eq!(proof_error(&flipped(JOURNAL)), Some(VerifyError::Journal));
    assert_eq!(proof_error(&flipped(IMAGE + 5)), Some(VerifyError::Image));
    assert_eq!(proof_error(&flipped(GENESIS + 40)), Some(VerifyError::Genesis));
    // A high-byte flip crosses the cutover and changes the required image.
    assert_eq!(proof_error(&flipped(ENDPOINT)), Some(VerifyError::Image));
    for field in [7, 8, 40, 48, 80, 111] {
        assert_eq!(
            proof_error(&flipped(ENDPOINT + field)),
            Some(VerifyError::ReceiptJournal),
            "endpoint byte {field}"
        );
    }
}

#[test]
fn a_damaged_seal_fails_the_proof() {
    // Bytes near the end of the receipt belong to the seal.
    let end = CONTAINER + container_len();
    for at in [end - 1, end - 100, end - 5_000] {
        assert!(
            matches!(
                proof_error(&flipped(at)),
                Some(VerifyError::Proof | VerifyError::Encoding | VerifyError::ReceiptKind | VerifyError::ReceiptJournal)
            ),
            "seal byte at {at} was not refused"
        );
    }
}

#[test]
fn trailing_and_missing_bytes_are_refused() {
    let mut c = container().to_vec();
    c.push(0);
    assert_eq!(verify(&c), Err(VerifyError::Encoding));
    let c = &container()[..container_len() - 1];
    assert_eq!(verify(c), Err(VerifyError::Encoding));
    assert_eq!(verify(&container()[..RECEIPT - CONTAINER]), Err(VerifyError::Container));
}

#[test]
fn the_context_is_bound_by_its_commitment() {
    let context = CONTAINER + container_len();
    // Tag, a peak, a header field near the end: all must be refused.
    for at in [context, context + 12, POINT.len() - 5, POINT.len() - 300] {
        assert!(VerifiedPoint::open(&flipped(at)).is_err(), "context byte at {at} was accepted");
    }
    let mut extra = POINT.to_vec();
    extra.push(0);
    assert!(VerifiedPoint::open(&extra).is_err());
}

#[test]
fn random_single_byte_damage_never_verifies() {
    // A deterministic stand-in for fuzzing: 300 positions spread over the
    // whole point, each flipped by a different bit. Without the PoW check of
    // context headers, flips in their unhashed fields (MMR roots and sizes,
    // kernel offset) were accepted.
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut accepted = Vec::new();
    for i in 0..300 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let at = (x % POINT.len() as u64) as usize;
        let mut b = POINT.to_vec();
        b[at] ^= 1 << (i % 8);
        if VerifiedPoint::open(&b).is_ok() {
            accepted.push(at);
        }
    }
    assert!(accepted.is_empty(), "damaged points accepted at {accepted:?}");
}

#[test]
fn a_receipt_the_proof_system_stops_on_is_refused() {
    // The receipt ends with the journal (8 + 264 bytes) and the verifier
    // parameters (32); before them lie the eight digests of the control
    // inclusion proof. A word there that is not a field element makes the
    // proof system panic while hashing instead of returning an error. Such
    // a receipt is refused like any other that fails, by both entries.
    let digests = container_len() - (8 + 264 + 32) - 8 * 32;
    assert_eq!(container()[digests - 8..digests], 8u64.to_le_bytes(), "layout of the real receipt");
    for word in [0, 3, 7, 8, 63] {
        let at = CONTAINER + digests + 4 * word;
        let mut point = POINT.to_vec();
        point[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let bare = point[CONTAINER..CONTAINER + container_len()].to_vec();
        let outcome = std::panic::catch_unwind(|| verify(&bare));
        assert_eq!(outcome.ok(), Some(Err(VerifyError::Proof)), "receipt with word {word} out of the field");
        let outcome = std::panic::catch_unwind(|| proof_error(&point));
        assert_eq!(outcome.ok(), Some(Some(VerifyError::Proof)), "point with word {word} out of the field");
    }
}
