//! Offline candidate verification. No branch selection or profile installation.
use super::*;
use std::{fs::File, io::Read};

const NOW: u64 = 2_000_000_000;

impl VerifiedPair {
    // Test vectors include valid receipts outside the wallet's admission list.
    // Verify their complete history for the wire and archive tests only.
    pub(in crate::node) fn verify_reference_history(
        m3: &[u8],
        m5: &[u8],
        m51: &[u8],
        now: u64,
    ) -> io::Result<Self> {
        use grin_kernel_verify::history::{self, Header};
        Net::Main.enter();
        let base = VerifiedPoint::open(m3).map_err(|e| invalid(format!("M3: {e}")))?;
        let h = Boundary::check_header(&base, now)?;
        let ep = base.endpoint();
        let wire = fly_chain_headers::write_header(h).ok_or_else(|| invalid("M5.1 header"))?;
        let (point, inner) = history::verify(m51, Header {
            height: ep.height(),
            hash: ep.header_hash(),
            work: ep.total_work(),
            root: ep.header_root(),
            context: ep.context_commitment(),
            wire: &wire,
            size: h.kernel_mmr_size,
            kernels: h.kernel_root.as_bytes(),
        }).map_err(|e| invalid(format!("M5.1 {e}")))?;
        if m51.get(inner.clone()) != Some(m5) {
            return Err(invalid("M5.1 embedded point differs from M5"));
        }
        let pair = Self {
            boundary: Boundary::from_point(h, point)?,
            files: Files::Received(m3.into(), m51.into()),
            inner: Some(inner),
        };
        pair.raw_excess().ok_or_else(|| invalid("M5.1 excess"))?;
        Ok(pair)
    }
}

fn rejection(m3: &[u8], m5: &[u8], now: u64) -> io::Result<io::Error> {
    VerifiedPair::authenticate(m3, m5, now)
        .err()
        .ok_or_else(|| io::Error::other("unexpectedly accepted GSZKR candidate"))
}

#[test]
fn received_files_do_not_resolve_through_embedded_heights() -> io::Result<()> {
    assert!(VerifiedPair::verify_candidate(OLD_M3, OLD_M5, NOW).is_err());
    assert!(VerifiedPair::previous_profile(NOW).is_ok());
    for (m3, m5, height, count) in [
        (OLD_M3, OLD_M5, 4_144_219, 6_480_966),
        (RELEASE_RECEIPT, RELEASE_KERNELS, 4_149_868, 6_487_074),
    ] {
        let mut input = (m3.to_vec(), m5.to_vec());
        let pair = VerifiedPair::authenticate(&input.0, &input.1, NOW)?;
        input.0.fill(0);
        input.1.fill(0);
        assert!(matches!(&pair.files, Files::Received(..)));
        let shared = pair.clone();
        assert!(std::ptr::eq(pair.export_bytes().0, shared.export_bytes().0));
        assert!(std::ptr::eq(pair.export_bytes().1, shared.export_bytes().1));
        assert_eq!(pair.export_bytes(), (m3, m5));
        assert_eq!(pair.header().height, height);
        assert_eq!(pair.kernels(), count);
        assert_eq!(pair.boundary_excess().0, height);
        assert_eq!(pair.header().kernel_mmr_size, mmr_size(count)?);
    }
    let embedded = VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    assert!(matches!(&embedded.files, Files::Embedded(..)));
    assert_eq!(
        rejection(OLD_M3, OLD_M5, 0)?.kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

fn flipped(bytes: &[u8], index: usize) -> io::Result<Vec<u8>> {
    let mut copy = bytes.to_vec();
    let byte = copy
        .get_mut(index)
        .ok_or_else(|| io::Error::other("fixture offset"))?;
    *byte ^= 1;
    Ok(copy)
}

#[test]
fn reject_wrong_image_genesis_height_work_context_and_m5_state() -> io::Result<()> {
    // Outer 12-byte framing, 8-byte container tag, 8-byte journal tag.
    // M3 image, genesis, then the authenticated height and work.
    for (offset, stage) in [
        (28, "different verifier"),
        (60, "genesis"),
        (172, "journal"),
        (212, "journal"),
    ] {
        let error = rejection(&flipped(OLD_M3, offset)?, OLD_M5, NOW)?;
        assert!(error.to_string().contains(stage), "{error}");
    }
    let mut trailing = OLD_M3.to_vec();
    trailing.push(0);
    assert!(rejection(&trailing, OLD_M5, NOW)?
        .to_string()
        .starts_with("M3"));
    // M5 image, starting state, end-state root, then final peak.
    for (offset, stage) in [
        (28, "program"),
        (60, "first kernel"),
        (173, "journal"),
        (OLD_M5.len().saturating_sub(1), "peaks"),
    ] {
        let error = rejection(OLD_M3, &flipped(OLD_M5, offset)?, NOW)?;
        assert!(error.to_string().contains(stage), "{error}");
    }
    let mut trailing = OLD_M5.to_vec();
    trailing.push(0);
    assert!(rejection(OLD_M3, &trailing, NOW)?
        .to_string()
        .starts_with("M5"));
    for (m3, m5) in [(OLD_M3, RELEASE_KERNELS), (RELEASE_RECEIPT, OLD_M5)] {
        let error = rejection(m3, m5, NOW)?;
        assert!(error.to_string().contains("boundaries disagree"), "{error}");
    }
    Ok(())
}

fn fixture(variable: &str, max: usize) -> io::Result<Vec<u8>> {
    let path = std::env::var_os(variable)
        .ok_or_else(|| io::Error::other(format!("missing {variable}")))?;
    let bound = u64::try_from(max)
        .map_err(io::Error::other)?
        .saturating_add(1);
    let mut bytes = Vec::new();
    File::open(path)?.take(bound).read_to_end(&mut bytes)?;
    Ok(bytes)
}

include!("../../../../../kernel-verify/src/point_maker_042/vectors.rs");

#[test]
#[ignore = "public Point Maker 0.4.2 fixtures GSZKR_M3_257, GSZKR_M5_257, GSZKR_M3_258, GSZKR_M5_258"]
fn point_maker_042_proves_m3_refuses_unpinned_m5() -> io::Result<()> {
    Net::Main.enter();
    for (height, size, root) in BOUNDARIES {
        let m3 = fixture(
            &format!("GSZKR_M3_{height}"),
            gpu_point::resume::MAX_POINT_BYTES,
        )?;
        let m5 = fixture(
            &format!("GSZKR_M5_{height}"),
            grin_kernel_verify::MAX_POINT_BYTES,
        )?;
        let base = VerifiedPoint::open(&m3).map_err(|e| invalid(format!("M3: {e}")))?;
        assert_eq!(base.tip().height, height);
        assert_eq!(base.tip().kernel_root.as_bytes(), root);
        assert_eq!(base.tip().kernel_mmr_size, size);
        assert!(matches!(
            grin_kernel_verify::open_point(&m5),
            Err(grin_kernel_verify::VerifyError::Image)
        ));
        let error = rejection(&m3, &m5, NOW)?;
        assert!(error.to_string().contains("program"), "{error}");
        eprintln!("Point Maker 0.4.2 verified M3 H={height} size={size}, M5 refused by image pin");
    }
    Ok(())
}

#[test]
fn m51_exact_pair_and_legacy_wire() -> io::Result<()> {
    let raw = crate::node::zerorisk::RELEASE_HISTORY;
    let old = VerifiedPair::verify_candidate(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
    assert!(old.export_history().is_none());
    assert!(VerifiedPair::verify_candidate(RELEASE_RECEIPT, raw, NOW).is_err());
    let pair = VerifiedPair::verify_history(RELEASE_RECEIPT, raw, NOW)?;
    assert_eq!(pair.header(), old.header());
    assert_eq!(pair.header().height, 4_149_868);
    assert_eq!(pair.kernels(), 6_487_074);
    assert_eq!(pair.raw_excess(), old.raw_excess());
    assert_eq!(pair.peaks(), old.peaks());
    assert_eq!(pair.export_bytes(), old.export_bytes());
    assert_eq!(pair.export_history().unwrap(), (RELEASE_RECEIPT, raw));
    assert!(VerifiedPair::verify_history(OLD_M3, raw, NOW).is_err());
    assert!(VerifiedPair::verify_history(RELEASE_RECEIPT, RELEASE_KERNELS, NOW).is_err());
    assert!(VerifiedPair::verify_history(RELEASE_RECEIPT, raw, 0).is_err());
    Ok(())
}

#[test]
fn m51_rejects_bad_length_origin_journal_endpoint_peaks_and_seal() {
    let raw = crate::node::zerorisk::RELEASE_HISTORY;
    let j = 16 + RELEASE_KERNELS.len();
    let r = j + 488 + 4;
    let reject = |raw: &[u8]| VerifiedPair::verify_history(RELEASE_RECEIPT, raw, NOW).is_err();
    for i in [
        0, 6, 8, 12, 72, j-5, j-4, j, j+8, j+40,
        j+264, j+272, j+304, j+312, j+344, j+376, j+408, j+416, j+424, j+456,
        r-4, r, r+4, r+500, raw.len()-1,
    ] {
        let mut bad = raw.to_vec();
        bad[i] ^= 0x80;
        assert!(reject(&bad), "accepted change at {i}");
    }
    for n in [0, 8, 12, j, r, raw.len()-1] {
        assert!(reject(&raw[..n]));
    }
    let mut bad = raw.to_vec();
    bad.push(0);
    assert!(reject(&bad));
    let size = (bad.len() - r) as u32;
    bad[r-4..r].copy_from_slice(&size.to_be_bytes());
    assert!(reject(&bad));
    bad.resize(grin_kernel_verify::history::LIMIT + 1, 0);
    assert!(reject(&bad));
}
