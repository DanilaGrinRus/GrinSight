//! This verifier and the one the wallet uses (`gpu-point`) are given the
//! same release point and have to name the same endpoint.
use grin_history_verify::context::VerifiedPoint;

const POINT: &[u8] = include_bytes!("data/GrinSight-Mainnet-4134220.gsz");
const IN_WALLET: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4134220.gsz");

#[test]
fn both_verifiers_name_the_same_endpoint() -> Result<(), Box<dyn std::error::Error>> {
    assert!(POINT == IN_WALLET, "the point of the tests is not the one built into the wallet");
    let here = VerifiedPoint::open(POINT).map_err(|error| error.to_string())?;
    let wallet = gpu_point::resume::VerifiedPoint::open(IN_WALLET).map_err(|error| error.to_string())?;
    let (a, b) = (here.endpoint(), wallet.endpoint());
    assert_eq!(a.height(), b.height());
    assert_eq!(a.header_hash(), b.header_hash());
    assert_eq!(a.total_work(), b.total_work());
    assert_eq!(a.header_root(), b.header_root());
    assert_eq!(a.context_commitment(), b.context_commitment());
    assert_eq!(a.height(), 4_134_220);
    assert_eq!(here.tip(), wallet.tip());

    // and they both refuse the same changed byte near the end of the file
    // (it lies in the proof receipt, before the context headers)
    let mut changed = POINT.to_vec();
    let at = changed.len() - 70_000 / 62 * 30;
    *changed.get_mut(at).ok_or("offset")? ^= 1;
    assert!(VerifiedPoint::open(&changed).is_err());
    assert!(gpu_point::resume::VerifiedPoint::open(&changed).is_err());
    Ok(())
}

#[test]
fn both_verifiers_refuse_a_receipt_the_proof_system_stops_on() {
    // A word of the control inclusion proof that is not a field element
    // makes the proof system panic. Neither verifier may go down with it.
    let container = u32::from_be_bytes(POINT[8..12].try_into().unwrap()) as usize;
    let at = 12 + container - (8 + 264 + 32) - 8 * 32;
    let mut changed = POINT.to_vec();
    changed[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    let here = std::panic::catch_unwind(|| VerifiedPoint::open(&changed).is_err());
    let wallet = std::panic::catch_unwind(|| gpu_point::resume::VerifiedPoint::open(&changed).is_err());
    assert_eq!(here.ok(), Some(true), "this verifier");
    assert_eq!(wallet.ok(), Some(true), "the verifier of the wallet");
}
