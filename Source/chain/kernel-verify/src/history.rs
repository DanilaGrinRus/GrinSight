//! WCN Mainnet M5.1. This module authenticates the PMMR history only.
//! The caller binds the full M3 header and checks the M5 peaks and excess.
use super::{open_point, verify_succinct, KernelPoint};
use blake2::{digest::consts::U32, Blake2b, Digest};

/// GSZKR 0.4.6 cut_kernel. The embedded M5 keeps its own kernel_join image.
pub const IMAGE: [u8; 32] = include!("history/image.rs");
const GENESIS: &[u8; 224] = include_bytes!("history/s0.bin");
const CUT_HEIGHT: u64 = 4_149_868;
const CUT_WORK: u64 = 2_380_867_795_415_769;
const CUT_HASH: [u8; 32] = [
    0x00, 0x02, 0xff, 0xdf, 0xda, 0xa5, 0x79, 0x83, 0x97, 0x11, 0x7e, 0xfe, 0x94, 0x4e, 0xc9, 0x03,
    0x25, 0xcb, 0xe3, 0x8b, 0x6e, 0xf6, 0x28, 0x06, 0x86, 0x8c, 0xcf, 0x02, 0xbe, 0xa6, 0xec, 0x1f,
];
const MAX: usize = super::MAX_RECEIPT;
const JOURNAL: usize = 8 + 32 + 2 * 224;
pub const LIMIT: usize = 20 + JOURNAL + 2 * MAX;
type Checked<T> = Result<T, &'static str>;
fn field<'a>(r: &mut &'a [u8], max: usize) -> Checked<&'a [u8]> {
    let (len, data) = r.split_at_checked(4).ok_or("length")?;
    let n = u32::from_be_bytes(len.try_into().unwrap()) as usize;
    if n == 0 || n > max {
        return Err("length");
    }
    let (val, tail) = data.split_at_checked(n).ok_or("truncated")?;
    *r = tail;
    Ok(val)
}
pub fn digest(data: &[u8]) -> [u8; 32] {
    Blake2b::<U32>::digest(data).into()
}

/// Values derived from the verified M3, never from the candidate journal.
pub struct Header<'a> {
    pub height: u64,
    pub hash: [u8; 32],
    pub work: u64,
    pub root: [u8; 32],
    pub context: [u8; 32],
    pub wire: &'a [u8],
    pub size: u64,
    pub kernels: &'a [u8],
}

/// Return the checked M5 and the exact range containing it, without
/// allocating a second copy or exposing an unchecked parser to the caller.
pub fn verify(raw: &[u8], h: Header<'_>) -> Checked<(KernelPoint, std::ops::Range<usize>)> {
    std::panic::catch_unwind(|| verify_inner(raw, h)).map_err(|_| "invalid")?
}

fn verify_inner(mut raw: &[u8], h: Header<'_>) -> Checked<(KernelPoint, std::ops::Range<usize>)> {
    if raw.len() > LIMIT || !raw.starts_with(b"G51PM01\0") {
        return Err("format");
    }
    raw = &raw[8..];
    let inner = field(&mut raw, MAX)?;
    let j = field(&mut raw, JOURNAL)?;
    let r = field(&mut raw, MAX)?;
    if !raw.is_empty()
        || j.len() != JOURNAL
        || &j[..8] != b"G51JM01\0"
        || j[8..40] != IMAGE
        || &j[40..264] != GENESIS
    {
        return Err("journal");
    }
    let end = &j[264..];
    if h.height < CUT_HEIGHT
        || (h.height == CUT_HEIGHT && (h.hash != CUT_HASH || h.work != CUT_WORK))
        || (h.height > CUT_HEIGHT && h.work <= CUT_WORK)
        || end[..8] != h.height.to_be_bytes()
        || end[8..40] != h.hash
        || end[40..48] != h.work.to_be_bytes()
        || end[48..80] != h.root
        || end[80..112] != h.context
        || end[112..144] != digest(h.wire)
    {
        return Err("M3 binding");
    }
    let kp = open_point(inner).map_err(|_| "M5")?;
    let k = &kp.kernels;
    let n = k.kernels();
    let size = n.checked_mul(2).ok_or("size")? - u64::from(n.count_ones());
    if n == 0
        || size != h.size
        || k.root() != h.kernels
        || n.to_be_bytes() != end[144..152]
        || end[152..160] != size.to_be_bytes()
        || end[160..192] != k.root()
        || end[192..] != k.peaks_commitment()
    {
        return Err("M5 binding");
    }
    verify_succinct(r, j, IMAGE).map_err(|_| "proof")?;
    Ok((kp, 12..12 + inner.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const POINT: &[u8] = include_bytes!("../../base-point/tests/data/GrinSight-Mainnet-4149868.gsk51");

    #[test]
    fn release_has_the_pinned_cut_kernel_receipt_and_exact_genesis() {
        let id: String = IMAGE.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            id,
            "4d180cb2c0b7165d88349a7b56ca879c8526819cfb00310840b62b0c93934068"
        );
        let mut raw = &POINT[8..];
        let kernels = field(&mut raw, MAX).unwrap();
        let journal = field(&mut raw, JOURNAL).unwrap();
        let proof = field(&mut raw, MAX).unwrap();
        assert!(raw.is_empty());
        assert_eq!(
            kernels,
            include_bytes!("../../base-point/tests/data/GrinSight-Mainnet-4149868.gskpoint")
                .as_slice()
        );
        assert_eq!(journal.len(), 488);
        assert_eq!(journal[8..40], IMAGE);
        assert_eq!(&journal[40..264], GENESIS);
        verify_succinct(proof, journal, IMAGE).unwrap();
        assert!(verify_succinct(proof, journal, crate::JOIN_IMAGE).is_err());
        let mut changed = journal.to_vec();
        changed[487] ^= 1;
        assert!(verify_succinct(proof, &changed, IMAGE).is_err());
        let mut extra = proof.to_vec();
        extra.push(0);
        assert!(verify_succinct(&extra, journal, IMAGE).is_err());
        assert!(verify_succinct(&proof[..proof.len() - 1], journal, IMAGE).is_err());
    }
}
