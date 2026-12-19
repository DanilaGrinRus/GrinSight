//! This verifier and the one the wallet uses (`gpu-point`) are given the
//! same release points and have to name the same endpoints.
#![cfg(feature = "context")]

use grin_history_verify::context::VerifiedPoint;
use grin_kernel_verify::{history, KernelPoint};

const POINT: &[u8] = include_bytes!("data/GrinSight-Mainnet-4134220.gsz");
const IN_WALLET: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4134220.gsz");
const SECOND: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4144219.gsz");
const CUT: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsz");
const HISTORY: &[u8] = include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gsk51");
const KERNELS: &[u8] =
    include_bytes!("../../fly-chain/src/node/GrinSight-Mainnet-4149868.gskpoint");

fn check_both(bytes: &[u8], height: u64) -> VerifiedPoint {
    let here = VerifiedPoint::open(bytes).expect("history verifier");
    let wallet = gpu_point::resume::VerifiedPoint::open(bytes).expect("wallet verifier");
    let (a, b) = (here.endpoint(), wallet.endpoint());
    assert_eq!(a.as_bytes(), b.as_bytes());
    assert_eq!(a.image_id(), b.image_id());
    assert_eq!(a.image_id(), bytes[28..60]);
    assert_eq!(a.height(), b.height());
    assert_eq!(a.header_hash(), b.header_hash());
    assert_eq!(a.total_work(), b.total_work());
    assert_eq!(a.header_root(), b.header_root());
    assert_eq!(a.context_commitment(), b.context_commitment());
    assert_eq!(a.height(), height);
    assert_eq!(here.tip(), wallet.tip());
    here
}

#[test]
fn both_verifiers_name_the_same_endpoint() -> Result<(), Box<dyn std::error::Error>> {
    assert!(
        POINT == IN_WALLET,
        "the point of the tests is not the one built into the wallet"
    );
    check_both(POINT, 4_134_220);
    check_both(SECOND, 4_144_219);
    let base = check_both(CUT, 4_149_868);
    assert_eq!(base.endpoint().image_id(), grin_history_verify::IMAGE_ID);
    assert_eq!(base.endpoint().total_work(), 2_380_867_795_415_769);
    assert_eq!(base.endpoint().header_hash(), grin_history_verify::CUT_HASH);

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
    let wallet =
        std::panic::catch_unwind(|| gpu_point::resume::VerifiedPoint::open(&changed).is_err());
    assert_eq!(here.ok(), Some(true), "this verifier");
    assert_eq!(wallet.ok(), Some(true), "the verifier of the wallet");
}

fn verify_history(
    point: &VerifiedPoint,
    raw: &[u8],
) -> Result<(KernelPoint, std::ops::Range<usize>), &'static str> {
    let e = point.endpoint();
    let h = point.tip();
    let wire = fly_chain_headers::write_header(h).expect("canonical M3 header");
    history::verify(
        raw,
        history::Header {
            height: e.height(),
            hash: e.header_hash(),
            work: e.total_work(),
            root: e.header_root(),
            context: e.context_commitment(),
            wire: &wire,
            size: h.kernel_mmr_size,
            kernels: h.kernel_root.as_bytes(),
        },
    )
}

#[test]
fn kernel_history_binds_the_entire_header_state_and_exact_inner_point() {
    let point = VerifiedPoint::open(CUT).unwrap();
    let (proof, inner) = verify_history(&point, HISTORY).unwrap();
    assert_eq!(proof.kernels.kernels(), 6_487_074);
    assert_eq!(&HISTORY[inner.clone()], KERNELS);
    let journal = inner.end + 4;
    let end = journal + 264;
    assert_eq!(&HISTORY[end..end + 112], point.endpoint().as_bytes());
    for at in [
        journal + 8,   // image
        journal + 263, // last byte of genesis
        end,           // height
        end + 8,       // block hash
        end + 40,      // work
        end + 48,      // history root
        end + 111,     // context
        end + 112,     // complete header digest
        end + 144,     // kernel count
        end + 152,     // PMMR size
        end + 160,     // kernel root
        end + 223,     // peak commitment
        inner.end - 1, // actual M5 peaks
        end + 228,     // outer receipt kind
    ] {
        let mut bad = HISTORY.to_vec();
        bad[at] ^= 1;
        assert!(verify_history(&point, &bad).is_err(), "byte {at}");
    }
    let mut bad = HISTORY.to_vec();
    bad.push(0);
    assert!(verify_history(&point, &bad).is_err());
    assert!(verify_history(&point, &HISTORY[..HISTORY.len() - 1]).is_err());
}

#[test]
#[ignore = "requires the GSZKR_046_KIT public acceptance vectors"]
fn gszkr_046_real_header_and_kernel_history_vectors() {
    use std::{fs::File, io::Read, path::PathBuf};
    let kit = PathBuf::from(std::env::var_os("GSZKR_046_KIT").expect("GSZKR_046_KIT"));
    for (height, kernels) in [
        (4_149_868, 6_487_074),
        (4_149_869, 6_487_075),
        (4_149_902, 6_487_109),
        (4_149_903, 6_487_110),
    ] {
        let read = |folder: &str, ext: &str, limit: usize| {
            let path = kit.join(format!(
                "{folder}/{height}/GrinSight-Mainnet-{height}.{ext}"
            ));
            let mut data = Vec::new();
            File::open(path)
                .unwrap()
                .take(limit as u64 + 1)
                .read_to_end(&mut data)
                .unwrap();
            assert!(data.len() <= limit);
            data
        };
        let limit = grin_history_verify::context::MAX_POINT_BYTES;
        let raw = read("points", "gsz", limit);
        let point = check_both(&raw, height);
        let m5 = read("points", "gskpoint", grin_kernel_verify::MAX_POINT_BYTES);
        let m51 = read("points", "gsk51", history::LIMIT);
        let (proof, inner) = verify_history(&point, &m51).unwrap();
        assert_eq!(proof.kernels.kernels(), kernels);
        assert_eq!(&m51[inner], m5.as_slice());
        if matches!(height, 4_149_868 | 4_149_902) {
            let old = read("negative", "gsz", limit);
            assert!(VerifiedPoint::open(&old).is_err());
            assert!(gpu_point::resume::VerifiedPoint::open(&old).is_err());
            let old_history = read("negative", "gsk51", history::LIMIT);
            assert!(verify_history(&point, &old_history).is_err());
        }
    }
}
