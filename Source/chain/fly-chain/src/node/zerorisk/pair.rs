//! Bind the two independently authenticated Mainnet boundaries before use.
#[cfg(test)]
use super::{RELEASE_KERNELS, RELEASE_RECEIPT};
use fly_chain_headers::{hash_bytes, rules::ahead_of, Net};
use fly_chain_state::mmr::Builder;
use gpu_point::resume::VerifiedPoint;
use grin_core::core::{hash::Hash, BlockHeader};
use grin_util::secp::{key::PublicKey, Secp256k1};
use std::{io, sync::Arc};

pub(crate) const OLD_M3: &[u8] = include_bytes!("../GrinSight-Mainnet-4144219.gsz");
pub(crate) const OLD_M5: &[u8] = include_bytes!("../GrinSight-Mainnet-4144219.gskpoint");

// BLAKE2b-256 of complete M3 artifacts. These select an embedded companion
// only after the receipt itself passed the pinned verifier.
const M3_4144219: [u8; 32] = [
    0x1e, 0x09, 0xcc, 0x4c, 0xc8, 0xf2, 0x84, 0x62, 0x03, 0xa5, 0x11, 0xb8, 0x45, 0xe2, 0xeb, 0xbd,
    0xc1, 0xd1, 0xa7, 0x0e, 0x09, 0xb3, 0xc0, 0x95, 0xe1, 0x3d, 0xc7, 0x4c, 0x03, 0x1c, 0xe2, 0xeb,
];
const M3_4149868: [u8; 32] = [
    0x4d, 0x6e, 0x74, 0x93, 0xc7, 0x5f, 0x96, 0x65, 0x0c, 0xbb, 0x52, 0x7b, 0xa0, 0x44, 0xcb, 0x18,
    0xcc, 0x07, 0x99, 0xdf, 0x4a, 0x36, 0x7f, 0x59, 0x3c, 0x5a, 0x60, 0x2c, 0x74, 0x2e, 0x2d, 0xcd,
];

pub(in crate::node) const RELEASE_HASH: [u8; 32] = [
    0x00, 0x02, 0xff, 0xdf, 0xda, 0xa5, 0x79, 0x83, 0x97, 0x11, 0x7e, 0xfe, 0x94, 0x4e, 0xc9, 0x03,
    0x25, 0xcb, 0xe3, 0x8b, 0x6e, 0xf6, 0x28, 0x06, 0x86, 0x8c, 0xcf, 0x02, 0xbe, 0xa6, 0xec, 0x1f,
];

pub(super) fn legacy(base: &VerifiedPoint) -> bool {
    base.source_digest() == M3_4144219
}

pub(super) fn release(base: &VerifiedPoint) -> bool {
    base.source_digest() == M3_4149868
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn mmr_size(count: u64) -> io::Result<u64> {
    count
        .checked_mul(2)
        .and_then(|size| size.checked_sub(u64::from(count.count_ones())))
        .filter(|size| *size != 0)
        .ok_or_else(|| invalid("M5 invalid kernel count"))
}

/// Both files have one provenance. A candidate never borrows an embedded
/// companion merely because its height or header hash matches a release.
#[derive(Clone)]
enum Files {
    #[cfg(test)]
    Embedded(&'static [u8], &'static [u8]),
    Received(Arc<[u8]>, Arc<[u8]>),
}

#[derive(Clone)]
pub(crate) struct VerifiedPair {
    boundary: Boundary,
    files: Files,
    // Present only after verification of the outer receipt. The M5 response
    // is the exact inner slice. Command 0x51 returns the enclosing history.
    inner: Option<std::ops::Range<usize>>,
}

#[derive(Clone)]
struct Boundary {
    header: BlockHeader,
    count: u64,
    peaks: Vec<Hash>,
    excess: PublicKey,
}

impl Boundary {
    fn check_header(base: &VerifiedPoint, now: u64) -> io::Result<&BlockHeader> {
        Net::Main.enter();
        let header = base.tip();
        if header.height != base.endpoint().height()
            || hash_bytes(header) != base.endpoint().header_hash()
            || header.total_difficulty().to_num() != base.endpoint().total_work()
        {
            return Err(invalid("M3 header is not its receipt boundary"));
        }
        if ahead_of(header, now) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "M3 boundary ahead of clock",
            ));
        }
        Ok(header)
    }

    fn verify(base: &VerifiedPoint, m5: &[u8], now: u64) -> io::Result<Self> {
        let header = Self::check_header(base, now)?;
        let point = grin_kernel_verify::open_point(m5).map_err(|e| invalid(format!("M5: {e}")))?;
        Self::from_point(header, point)
    }

    fn from_point(header: &BlockHeader, point: grin_kernel_verify::KernelPoint) -> io::Result<Self> {
        let count = point.kernels.kernels();
        let size = mmr_size(count)?;
        if header.kernel_mmr_size != size || header.kernel_root.as_bytes() != point.kernels.root() {
            return Err(invalid("M3 and M5 kernel boundaries disagree"));
        }
        let peaks: Vec<Hash> = point.peaks.iter().map(|p| Hash::from_vec(p)).collect();
        let mmr =
            Builder::from_peaks(size, &peaks).ok_or_else(|| invalid("M5 invalid PMMR peaks"))?;
        if mmr.size() != size || mmr.root() != header.kernel_root {
            return Err(invalid("M5 inconsistent PMMR root"));
        }
        let sum = point.kernels.sum();
        let secp = Secp256k1::without_caps();
        let excess =
            PublicKey::from_slice(&secp, &sum).map_err(|_| invalid("M5 invalid excess sum"))?;
        if excess.serialize_vec(&secp, true).as_slice() != sum {
            return Err(invalid("M5 non-canonical excess sum"));
        }
        Ok(Self {
            header: header.clone(),
            count,
            peaks,
            excess,
        })
    }
}

impl VerifiedPair {
    #[cfg(test)]
    pub(crate) fn open(m3: &[u8], m5: &[u8], now: u64) -> io::Result<Self> {
        Net::Main.enter();
        let base = VerifiedPoint::open(m3).map_err(|e| invalid(format!("M3: {e}")))?;
        Self::bind(&base, m5, now)
    }

    /// Only for the release and its migration tests. The store supplies the
    /// immutable verified base, never the tip of an advanced local journal.
    #[cfg(test)]
    pub(super) fn bind(base: &VerifiedPoint, m5: &[u8], now: u64) -> io::Result<Self> {
        let boundary = Boundary::verify(base, m5, now)?;
        let release_pair = release(base)
            && boundary.header.height == super::HEIGHT
            && hash_bytes(&boundary.header) == RELEASE_HASH
            && m5 == RELEASE_KERNELS;
        let files = release_pair.then_some(Files::Embedded(RELEASE_RECEIPT, RELEASE_KERNELS));
        #[cfg(test)]
        let files = files.or_else(|| {
            (base.source_digest() == M3_4144219 && m5 == OLD_M5)
                .then_some(Files::Embedded(OLD_M3, OLD_M5))
        });
        Ok(Self {
            boundary,
            inner: None,
            files: files.ok_or_else(|| invalid("unrecognized ZeroRisk pair"))?,
        })
    }

    /// Verify the two received files, independently of the remote catalog,
    /// file names, bundled receipts and migration policy. The caller must
    /// still establish the selected branch and activate the generation.
    pub(crate) fn verify_candidate(m3: &[u8], m5: &[u8], now: u64) -> io::Result<Self> {
        use super::pins;
        pins::check(m3, pins::M3)?;
        pins::check(m5, pins::M5)?;
        Self::authenticate(m3, m5, now)
    }

    pub(super) fn previous_profile(now: u64) -> io::Result<Self> {
        super::pins::previous_profile()?;
        Self::authenticate(OLD_M3, OLD_M5, now)
    }

    fn authenticate(m3: &[u8], m5: &[u8], now: u64) -> io::Result<Self> {
        if m3.is_empty() || m3.len() > gpu_point::resume::MAX_POINT_BYTES {
            return Err(invalid("M3 invalid point size"));
        }
        if m5.is_empty() || m5.len() > grin_kernel_verify::MAX_POINT_BYTES {
            return Err(invalid("M5 invalid point size"));
        }
        Net::Main.enter();
        let base = VerifiedPoint::open(m3).map_err(|e| invalid(format!("M3: {e}")))?;
        let boundary = Boundary::verify(&base, m5, now)?;
        Ok(Self {
            boundary,
            inner: None,
            files: Files::Received(m3.into(), m5.into()),
        })
    }

    fn check_history_files(m3: &[u8], raw: &[u8]) -> io::Result<()> {
        use super::pins;
        if m3.is_empty() || m3.len() > gpu_point::resume::MAX_POINT_BYTES || raw.len() > grin_kernel_verify::history::LIMIT {
            return Err(invalid("M5.1 invalid pair size"));
        }
        pins::check(m3, pins::M3)?;
        pins::check(raw, pins::M51)?;
        Ok(())
    }

    pub(crate) fn verify_history(m3: &[u8], raw: &[u8], now: u64) -> io::Result<Self> {
        Self::check_history_files(m3, raw)?;
        Net::Main.enter();
        let base = VerifiedPoint::open(m3).map_err(|_| invalid("M5.1 invalid M3"))?;
        Self::bind_history(&base, m3, raw, now)
    }

    /// Only the unchanged base of the freshly verified release anchor can
    /// supply M3 here. The digest covers the entire proof and its context.
    /// Imported and network files always go through verify_history.
    pub(super) fn from_release_base(base: &VerifiedPoint, now: u64) -> io::Result<Self> {
        let (m3, raw) = (super::RELEASE_RECEIPT, super::RELEASE_HISTORY);
        Self::check_history_files(m3, raw)?;
        if !release(base) || base.tip().height != super::HEIGHT {
            return Err(invalid("M5.1 requires the verified release boundary"));
        }
        Self::bind_history(base, m3, raw, now)
    }

    fn bind_history(base: &VerifiedPoint, m3: &[u8], raw: &[u8], now: u64) -> io::Result<Self> {
        use super::pins;
        use grin_kernel_verify::history::{self, Header};
        let h = Boundary::check_header(base, now)?;
        let ep = base.endpoint();
        let wire = fly_chain_headers::write_header(h).ok_or_else(|| invalid("M5.1 header"))?;
        let (point, inner) = history::verify(raw, Header {
            height: ep.height(),
            hash: ep.header_hash(),
            work: ep.total_work(),
            root: ep.header_root(),
            context: ep.context_commitment(),
            wire: &wire,
            size: h.kernel_mmr_size,
            kernels: h.kernel_root.as_bytes(),
        }).map_err(|e| invalid(format!("M5.1 {e}")))?;
        pins::check(raw.get(inner.clone()).ok_or_else(|| invalid("M5.1 embedded point"))?, pins::M5)?;
        let pair = Self {
            boundary: Boundary::from_point(h, point)?,
            files: Files::Received(m3.into(), raw.into()),
            inner: Some(inner),
        };
        pair.raw_excess().ok_or_else(|| invalid("M5.1 excess"))?;
        Ok(pair)
    }

    pub(crate) fn header(&self) -> &BlockHeader {
        &self.boundary.header
    }
    pub(crate) fn kernels(&self) -> u64 {
        self.boundary.count
    }
    pub(crate) fn peaks(&self) -> &[Hash] {
        &self.boundary.peaks
    }
    /// Return the scope with the sum: callers must not label it with a later tip.
    /// Preserve the sign encoded by the audited SEC1 public key.
    pub(crate) fn raw_excess(&self) -> Option<grin_util::secp::pedersen::Commitment> {
        let (height, key) = self.boundary_excess();
        if height != self.header().height { return None; }
        thread_local! {
            static SECP: Secp256k1 = Secp256k1::with_caps(grin_util::secp::ContextFlag::Commit);
        }
        SECP.with(|secp| grin_util::secp::pedersen::Commitment::from_pubkey(secp, key).ok())
    }

    pub(crate) fn boundary_excess(&self) -> (u64, &PublicKey) {
        (self.boundary.header.height, &self.boundary.excess)
    }

    #[cfg(test)]
    fn excess(&self) -> [u8; 33] {
        self.boundary_excess()
            .1
            .serialize_vec(&Secp256k1::without_caps(), true)
            .as_slice()
            .try_into()
            .expect("compressed secp256k1 public key")
    }
    pub(crate) fn export_bytes(&self) -> (&[u8], &[u8]) {
        let (headers, raw) = self.files();
        // The range was checked against this immutable buffer in verify_history.
        // Never substitute a complete history for an absent embedded point.
        let kernels = match &self.inner {
            Some(range) => raw.get(range.clone()).unwrap_or_default(),
            None => raw,
        };
        (headers, kernels)
    }

    pub(crate) fn export_history(&self) -> Option<(&[u8], &[u8])> {
        self.inner.as_ref().map(|_| self.files())
    }

    fn files(&self) -> (&[u8], &[u8]) {
        match &self.files {
            #[cfg(test)]
            Files::Embedded(m3, m5) => (m3, m5),
            Files::Received(m3, m5) => (m3, m5),
        }
    }
}

#[cfg(test)]
mod candidate_tests;

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 2_000_000_000;
    #[test]
    fn former_real_pair_is_usable_for_migration_tests() -> io::Result<()> {
        let pair = VerifiedPair::open(OLD_M3, OLD_M5, NOW)?;
        assert_eq!(pair.header().height, 4_144_219);
        assert_eq!(pair.kernels(), 6_480_966);
        assert_eq!(pair.export_bytes(), (OLD_M3, OLD_M5));
        Ok(())
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn mainnet_pair_matches_independent_report() -> io::Result<()> {
        let pair = VerifiedPair::open(RELEASE_RECEIPT, RELEASE_KERNELS, NOW)?;
        assert_eq!(pair.export_bytes(), (RELEASE_RECEIPT, RELEASE_KERNELS));
        assert_eq!(RELEASE_RECEIPT.len(), 250_350);
        assert_eq!(RELEASE_KERNELS.len(), 224_349);
        assert_eq!(
            hex(&gpu_point::IMAGE_ID),
            "1c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9fb9013e3d54cd1da7"
        );
        assert_eq!(
            hex(&grin_kernel_verify::JOIN_IMAGE),
            "c3f405d060510ae6edef2f804c67393a397aff24cdad36c5365749ab4a26a956"
        );
        assert_eq!(pair.header().height, 4_149_868);
        assert_eq!(
            hex(&hash_bytes(pair.header())),
            "0002ffdfdaa5798397117efe944ec90325cbe38b6ef62806868ccf02bea6ec1f"
        );
        assert_eq!(pair.kernels(), 6_487_074);
        assert_eq!(pair.header().kernel_mmr_size, 12_974_137);
        assert_eq!(pair.peaks().len(), 11);
        assert_eq!(
            hex(pair.header().kernel_root.as_bytes()),
            "04ac9f955977c75d008989164033fb6e237a0052118fd6df36f3b5bd0bed9c5a"
        );
        assert_eq!(
            hex(&pair.excess()),
            "02f2df158715447c25749847e2088b7ae9b32abed786d323c3fa12f2e6baddbad6"
        );
        let restored = Builder::from_peaks(12_974_137, pair.peaks()).unwrap();
        assert_eq!(restored.root(), pair.header().kernel_root);
        Ok(())
    }

    #[test]
    fn reject_mixed_boundaries_and_unframed_m3() {
        for (m3, m5) in [(RELEASE_RECEIPT, OLD_M5), (OLD_M3, RELEASE_KERNELS)] {
            let why = VerifiedPair::open(m3, m5, NOW).err().unwrap();
            assert!(
                why.to_string().contains("kernel boundaries disagree"),
                "{why}"
            );
        }
        let mut trailing = RELEASE_RECEIPT.to_vec();
        trailing.push(0);
        assert!(VerifiedPair::open(&trailing, RELEASE_KERNELS, NOW).is_err());
        trailing.resize(gpu_point::resume::MAX_POINT_BYTES + 1, 0);
        assert!(VerifiedPair::open(&trailing, RELEASE_KERNELS, NOW).is_err());
        assert!(mmr_size(0).is_err());
        assert!(mmr_size(u64::MAX / 2 + 1).is_err());
        assert_eq!(mmr_size(3).unwrap(), 4);
    }
}
