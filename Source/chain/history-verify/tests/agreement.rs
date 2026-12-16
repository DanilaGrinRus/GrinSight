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
