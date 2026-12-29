//! The frame of a `.gszkr` file. Its checksum finds damage, not forgery.
use crate::Refused;
use flate2::{Decompress, FlushDecompress, Status};
use sha2::{Digest, Sha256};

const MAGIC: &[u8; 8] = b"GSZKR001";
/// Unified point, Mainnet, RISC Zero 3.2.0, zlib.
const KIND: [u8; 4] = [3, 1, 1, 1];
const HEADER: usize = 24;
const CHECKSUM: usize = 32;
const PART: usize = 3 * 1024 * 1024;
/// What the format allows. A file from the network has a lower limit.
pub const MAX_FILE: usize = PART * 3 + 128 * 1024;

/// Files of the points made for RISC Zero 3.1.0, by their first bytes.
const RETIRED: [&[u8; 8]; 5] = [b"GRINPT1\0", b"GRINKPT1", b"G51PM01\0", b"GRINRPT1", b"GRINRPT2"];

/// Receipt, continuation of headers and kernels, continuation of outputs.
pub(crate) fn unpack(file: &[u8]) -> Result<[Vec<u8>; 3], Refused> {
    if RETIRED.iter().any(|magic| file.starts_with(*magic)) {
        return Err(Refused::Retired);
    }
    if file.len() <= HEADER + CHECKSUM || file.len() > MAX_FILE {
        return Err(Refused::File);
    }
    let (data, sum) = file.split_at(file.len() - CHECKSUM);
    if !data.starts_with(MAGIC) || data[8..12] != KIND || Sha256::digest(data).as_slice() != sum {
        return Err(Refused::File);
    }
    let mut sizes = [0usize; 3];
    for (size, bytes) in sizes.iter_mut().zip(data[12..HEADER].as_chunks::<4>().0) {
        *size = u32::from_be_bytes(*bytes) as usize;
        if *size == 0 || *size > PART {
            return Err(Refused::File);
        }
    }
    let total: usize = sizes.iter().sum();
    // one byte more than announced: a longer stream does not end in it
    let mut out = vec![0; total + 1];
    let packed = &data[HEADER..];
    let mut zlib = Decompress::new(true);
    let status = zlib.decompress(packed, &mut out, FlushDecompress::Finish).map_err(|_| Refused::File)?;
    if status != Status::StreamEnd || zlib.total_in() != packed.len() as u64 || zlib.total_out() != total as u64 {
        return Err(Refused::File);
    }
    out.truncate(total);
    let outputs = out.split_off(sizes[0] + sizes[1]);
    let headers = out.split_off(sizes[0]);
    Ok([out, headers, outputs])
}
