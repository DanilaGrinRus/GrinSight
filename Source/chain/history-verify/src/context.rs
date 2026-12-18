//! Point files (`GRINPT1`): a receipt container followed by the context of
//! grin-rfcs#96 §4. Opening a point verifies the receipt, rebuilds the header
//! verifier at the endpoint and checks the context commitment.
use crate::{verify, VerifiedEndpoint, VerifyError, MAX_CONTAINER_BYTES};
use blake2::blake2b::Blake2b;
use fly_chain_headers::{
    genesis::{GenesisError, GenesisVerifier},
    hash_bytes,
    peaks::Peaks,
    read_header, write_header, Net, MAX_HEADER_LEN,
};
use grin_core::core::{hash::Hash, BlockHeader};
use std::{error::Error, fmt};

const POINT_MAGIC: &[u8; 8] = b"GRINPT1\0";
const CONTEXT_MAGIC: &[u8; 8] = b"GRINCTX1";
const CONTEXT_HEADERS: usize = 62;
const MAX_PEAKS: usize = 64;
const CONTEXT_DOMAIN: &[u8] = b"GRIN history checkpoint v1";
const MAX_CONTEXT_BYTES: usize = 10 + 32 * MAX_PEAKS + CONTEXT_HEADERS * (2 + MAX_HEADER_LEN);
pub const MAX_POINT_BYTES: usize = 12 + MAX_CONTAINER_BYTES + MAX_CONTEXT_BYTES;

#[derive(Debug)]
pub enum PointError {
    Format,
    Proof(VerifyError),
    Context,
    Consensus(GenesisError),
}

impl fmt::Display for PointError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => out.write_str("invalid GPU point format"),
            Self::Proof(error) => write!(out, "GPU point receipt: {error}"),
            Self::Context => out.write_str("resume context does not match the verified receipt"),
            Self::Consensus(error) => {
                write!(out, "resume context fails consensus checks: {error:?}")
            }
        }
    }
}

impl Error for PointError {}

fn take<'a>(bytes: &mut &'a [u8], size: usize) -> Result<&'a [u8], PointError> {
    let (value, rest) = bytes.split_at_checked(size).ok_or(PointError::Format)?;
    *bytes = rest;
    Ok(value)
}

fn read_u16(bytes: &mut &[u8]) -> Result<usize, PointError> {
    let encoded = take(bytes, 2)?.try_into().map_err(|_| PointError::Format)?;
    Ok(usize::from(u16::from_be_bytes(encoded)))
}

fn read_context(
    mut raw: &[u8],
    endpoint: &VerifiedEndpoint,
) -> Result<GenesisVerifier, PointError> {
    if raw.len() > MAX_CONTEXT_BYTES || take(&mut raw, 8)? != CONTEXT_MAGIC {
        return Err(PointError::Format);
    }
    let counts = take(&mut raw, 2)?;
    let peak_count = usize::from(counts[0]);
    let header_count = usize::from(counts[1]);
    let size = endpoint
        .height()
        .checked_add(1)
        .ok_or(PointError::Context)?;
    if peak_count > MAX_PEAKS || header_count as u64 != size.min(CONTEXT_HEADERS as u64) {
        return Err(PointError::Context);
    }
    let first = size - header_count as u64;
    let (peak_bytes, _) = take(&mut raw, 32 * peak_count)?.as_chunks::<32>();
    let peaks = peak_bytes
        .iter()
        .map(|bytes| Hash::from_vec(bytes))
        .collect();
    let peaks = Peaks::from_parts(first, peaks).map_err(|_| PointError::Context)?;

    Net::Main.enter();
    let mut headers = Vec::with_capacity(header_count);
    for _ in 0..header_count {
        let len = read_u16(&mut raw)?;
        let encoded = take(&mut raw, len)?;
        let header = read_header(encoded).ok_or(PointError::Format)?;
        if write_header(&header).as_deref() != Some(encoded) {
            return Err(PointError::Format);
        }
        headers.push(header);
    }
    if !raw.is_empty() || headers.first().is_none_or(|header| header.height != first) {
        return Err(PointError::Context);
    }
    // If the cutover is still visible, require the exact block and work in
    // this window as well as the authenticated cut_header ancestry.
    if first <= crate::CUT_HEIGHT && crate::CUT_HEIGHT <= endpoint.height() {
        let base = &headers[(crate::CUT_HEIGHT - first) as usize];
        if base.height != crate::CUT_HEIGHT
            || hash_bytes(base) != crate::CUT_HASH
            || base.total_difficulty().to_num() != crate::CUT_WORK
        {
            return Err(PointError::Context);
        }
    }
    // A Grin header hash covers only the proof of work; the other fields are
    // bound to it by the PoW itself. Checking the PoW of every context header
    // binds all of their bytes to the committed hash chain, so no field of the
    // context can be changed without failing here.
    for header in headers.iter().filter(|header| header.height > 0) {
        grin_core::pow::verify_size(header).map_err(|_| PointError::Context)?;
    }

    // At a non-genesis boundary the oldest header supplies the preceding
    // cumulative work for the next row. Its own difficulty is dropped from
    // the 61-row consensus window before the verifier can be used.
    let verifier =
        GenesisVerifier::resume_local(Net::Main, &headers, peaks, (first > 0).then_some(0))
            .map_err(PointError::Consensus)?;
    let tip = verifier.tip();
    if tip.height != endpoint.height()
        || hash_bytes(tip) != endpoint.header_hash()
        || tip.total_difficulty().to_num() != endpoint.total_work()
        || verifier.peaks().root().as_bytes() != endpoint.header_root()
    {
        return Err(PointError::Context);
    }

    let mut hasher = Blake2b::new(32);
    hasher.update(CONTEXT_DOMAIN);
    hasher.update(&write_header(tip).ok_or(PointError::Format)?);
    let mut previous = 0;
    for (index, header) in headers.iter().enumerate() {
        let total = header.total_difficulty().to_num();
        if first == 0 && header_count < CONTEXT_HEADERS || index > 0 {
            let timestamp =
                u64::try_from(header.timestamp.timestamp()).map_err(|_| PointError::Context)?;
            let work = total.checked_sub(previous).ok_or(PointError::Context)?;
            hasher.update(&timestamp.to_be_bytes());
            hasher.update(&work.to_be_bytes());
            hasher.update(&header.pow.secondary_scaling.to_be_bytes());
            hasher.update(&[u8::from(header.pow.is_secondary())]);
        }
        previous = total;
    }
    for peak in verifier.peaks().hashes() {
        hasher.update(peak.as_bytes());
    }
    if hasher.finalize().as_bytes() != endpoint.context_commitment() {
        return Err(PointError::Context);
    }
    Ok(verifier)
}

/// The point file proves the prefix. Each appended header is checked with the
/// same consensus code as the ordinary verification from genesis.
#[derive(Clone)]
pub struct VerifiedPoint {
    endpoint: VerifiedEndpoint,
    verifier: GenesisVerifier,
}

impl VerifiedPoint {
    pub fn open(mut bytes: &[u8]) -> Result<Self, PointError> {
        if bytes.len() > MAX_POINT_BYTES || take(&mut bytes, 8)? != POINT_MAGIC {
            return Err(PointError::Format);
        }
        let length = take(&mut bytes, 4)?
            .try_into()
            .map_err(|_| PointError::Format)?;
        let length = usize::try_from(u32::from_be_bytes(length)).map_err(|_| PointError::Format)?;
        if length > MAX_CONTAINER_BYTES {
            return Err(PointError::Format);
        }
        let receipt = take(&mut bytes, length)?;
        let endpoint = verify(receipt).map_err(PointError::Proof)?;
        let verifier = read_context(bytes, &endpoint)?;
        Ok(Self { endpoint, verifier })
    }

    pub fn endpoint(&self) -> &VerifiedEndpoint {
        &self.endpoint
    }

    pub fn tip(&self) -> &BlockHeader {
        self.verifier.tip()
    }

    /// An untrusted context header is never returned through this API.
    pub fn append(&mut self, raw_header: &[u8], now: u64) -> Result<(), PointError> {
        Net::Main.enter();
        let header = read_header(raw_header).ok_or(PointError::Format)?;
        if write_header(&header).as_deref() != Some(raw_header) {
            return Err(PointError::Format);
        }
        self.verifier
            .push(&header, now)
            .map_err(PointError::Consensus)
    }
}
