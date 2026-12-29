//! Raw containers exercise both verifiers without a Grin context.
use grin_history_verify as history;

const BASE: &[u8] = include_bytes!("../../base-point/tests/data/GrinSight-Mainnet-4149868.gsz");
const OLD: &[u8] = include_bytes!("data/GrinSight-Mainnet-4134220.gsz");
const HEIGHT: u64 = 4_149_868;
const WORK: u64 = 2_380_867_795_415_769;
const IMAGE: usize = 8 + 8;
const END: usize = IMAGE + 32 + 112;
const PROOF: usize = END + 112;

fn container(point: &[u8]) -> &[u8] {
    let length = u32::from_be_bytes(point[8..12].try_into().unwrap()) as usize;
    &point[12..12 + length]
}

macro_rules! both_reject {
    ($raw:expr, $error:ident) => {{
        assert_eq!(history::verify($raw), Err(history::VerifyError::$error));
        assert_eq!(gpu_point::verify($raw), Err(gpu_point::VerifyError::$error));
    }};
}

#[test]
fn one_outer_image_for_each_height_and_a_strict_work_floor() {
    let old: [u8; 32] = container(OLD)[IMAGE..IMAGE + 32].try_into().unwrap();
    let active = history::IMAGE_ID;
    let hex: String = active.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        "1c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9fb9013e3d54cd1da7"
    );
    assert_eq!(gpu_point::IMAGE_ID, active);
    assert_ne!(old, active);

    for (height, expected, wrong, work) in [
        (HEIGHT - 1, old, active, WORK - 1),
        (HEIGHT, active, old, WORK),
        (HEIGHT + 1, active, old, WORK + 1),
    ] {
        assert_eq!(history::image_for_height(height), expected);
        assert_eq!(gpu_point::image_for_height(height), expected);
        let mut raw = container(BASE)[..PROOF + 1].to_vec();
        raw[END..END + 8].copy_from_slice(&height.to_be_bytes());
        raw[END + 40..END + 48].copy_from_slice(&work.to_be_bytes());
        raw[IMAGE..IMAGE + 32].copy_from_slice(&wrong);
        both_reject!(&raw, Image);
        raw[IMAGE..IMAGE + 32].copy_from_slice(&expected);
        // Only the right ID and work may reach the deliberately short proof.
        both_reject!(&raw, Encoding);
        if height == HEIGHT {
            raw[END + 8] ^= 1;
            both_reject!(&raw, Endpoint);
            raw[END + 8] ^= 1;
        }
        if height >= HEIGHT {
            for wrong in [WORK - 1, if height == HEIGHT { WORK + 1 } else { WORK }] {
                raw[END + 40..END + 48].copy_from_slice(&wrong.to_be_bytes());
                both_reject!(&raw, Endpoint);
            }
        }
    }
}

#[test]
fn reject_wrong_kind_and_impossible_seal_lengths_before_decoding() {
    let mut raw = container(BASE).to_vec();
    for kind in [0u32, 2, 3, u32::MAX] {
        raw[PROOF..PROOF + 4].copy_from_slice(&kind.to_le_bytes());
        both_reject!(&raw, ReceiptKind);
    }
    raw[PROOF..PROOF + 4].copy_from_slice(&1u32.to_le_bytes());
    for words in [0u64, (raw.len() / 4) as u64, u64::MAX] {
        raw[PROOF + 4..PROOF + 12].copy_from_slice(&words.to_le_bytes());
        both_reject!(&raw, Encoding);
    }
}
