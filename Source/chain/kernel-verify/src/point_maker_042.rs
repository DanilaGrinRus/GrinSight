//! Historical examples only. This module and its image are absent in normal builds.
use super::*;
use std::{fs::File, io::Read};

include!("point_maker_042/vectors.rs");

// Pinned from the published 0.4.2 evidence. Never take this from the input.
pub(super) const IMAGE: [u8; 32] = [
    0x79, 0xa0, 0x88, 0xde, 0x0b, 0xd0, 0xb8, 0xef, 0x92, 0x72, 0xbc, 0x98, 0xc0, 0x65, 0x12, 0x36,
    0xd0, 0x6e, 0x7b, 0xdb, 0x48, 0x41, 0x12, 0x12, 0xcb, 0xb3, 0x02, 0xb4, 0xb8, 0xeb, 0xed, 0xf9,
];

#[test]
#[ignore = "public Point Maker 0.4.2 fixtures GSZKR_M5_257 and GSZKR_M5_258"]
fn point_maker_042_accepts_matched_pairs_rejects_crossed_pairs(
) -> Result<(), Box<dyn std::error::Error>> {
    for (height, _, _) in BOUNDARIES {
        let path = std::env::var(format!("GSZKR_M5_{height}"))?;
        let mut bytes = Vec::new();
        File::open(path)?
            .take(u64::try_from(MAX_POINT_BYTES)?.saturating_add(1))
            .read_to_end(&mut bytes)?;
        assert!(matches!(open_point(&bytes), Err(VerifyError::Image)));
        let point = open_point_for(&bytes, Program::PointMaker042)?;
        let count = point.kernels.kernels();
        let size = count
            .checked_mul(2)
            .and_then(|n| n.checked_sub(u64::from(count.count_ones())))
            .ok_or("invalid M5 count")?;
        // fly-chain independently proves these same boundaries from the two
        // public M3 files. Crossing the verified M5s must fail on both fields.
        for (m3_height, m3_size, m3_root) in BOUNDARIES {
            assert_eq!(size == m3_size, height == m3_height);
            assert_eq!(point.kernels.root() == m3_root, height == m3_height);
        }
        eprintln!("Point Maker 0.4.2 test-only M5 H={height} kernels={count} size={size}");
    }
    Ok(())
}
