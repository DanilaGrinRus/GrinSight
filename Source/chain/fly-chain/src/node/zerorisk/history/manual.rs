//! A manual import has a distinct, private encoding even if every file
//! happens to equal a public release. The existing m51-current checksum binds
//! the metadata, the complete header and all files in one bank.
use super::{invalid, VerifiedPair, M3, M51};
use crate::node::range_history::Candidate;
use fly_chain_headers::{write_header, Net, MAX_HEADER_LEN};
use sha2::{Digest, Sha256};
use std::io;

const MANUAL: &[u8; 8] = b"GS51IN2\0";
const M6: usize = grin_rangeproof_verify::MAX_POINT_BYTES;
pub(super) const LIMIT: usize = 8 + 2 + 2 + MAX_HEADER_LEN + 4 * 32 + 12 + M3 + M51 + M6;

pub(super) struct Bank<'a> {
    pub(super) headers: &'a [u8],
    pub(super) history: &'a [u8],
    pub(super) range: Option<&'a [u8]>,
    prefix: Option<&'a [u8]>,
}

fn version(range: Option<&[u8]>) -> io::Result<u8> {
    match range {
        None => Ok(0),
        Some(raw) if raw.starts_with(b"GRINRPT1") => Ok(1),
        Some(raw) if raw.starts_with(b"GRINRPT2") => Ok(2),
        _ => Err(invalid()),
    }
}

pub(super) fn metadata(pair: &VerifiedPair, range: Option<&[u8]>) -> io::Result<Vec<u8>> {
    let (a, b) = pair.export_history().ok_or_else(invalid)?;
    let (_, kernels) = pair.export_bytes();
    let header = write_header(pair.header()).ok_or_else(invalid)?;
    let mut out = MANUAL.to_vec();
    out.extend([Net::Main.tag(), version(range)?]);
    out.extend(
        u16::try_from(header.len())
            .map_err(|_| invalid())?
            .to_be_bytes(),
    );
    out.extend(header);
    for part in [a, kernels, b, range.unwrap_or_default()] {
        out.extend(Sha256::digest(part));
    }
    for len in [a.len(), b.len(), range.map_or(0, |r| r.len())] {
        out.extend(u32::try_from(len).map_err(|_| invalid())?.to_be_bytes());
    }
    Ok(out)
}

fn length(raw: &mut &[u8]) -> io::Result<usize> {
    let (len, rest) = raw.split_at_checked(4).ok_or_else(invalid)?;
    *raw = rest;
    Ok(u32::from_be_bytes(len.try_into().map_err(|_| invalid())?) as usize)
}

impl<'a> Bank<'a> {
    pub(super) fn decode(buf: &'a [u8]) -> io::Result<Self> {
        let mut raw = buf;
        let manual = buf.starts_with(MANUAL);
        if manual {
            let width = u16::from_be_bytes(
                buf.get(10..12)
                    .ok_or_else(invalid)?
                    .try_into()
                    .map_err(|_| invalid())?,
            ) as usize;
            if width > MAX_HEADER_LEN {
                return Err(invalid());
            }
            let offset = width.checked_add(12 + 4 * 32).ok_or_else(invalid)?;
            raw = buf.get(offset..).ok_or_else(invalid)?;
        }
        let n = length(&mut raw)?;
        let (m, k) = if manual {
            (length(&mut raw)?, length(&mut raw)?)
        } else {
            (raw.len().checked_sub(n).ok_or_else(invalid)?, 0)
        };
        if !(1..=M3).contains(&n) || !(1..=M51).contains(&m) || k > M6 {
            return Err(invalid());
        }
        let (headers, rest) = raw.split_at_checked(n).ok_or_else(invalid)?;
        let (history, range) = rest.split_at_checked(m).ok_or_else(invalid)?;
        if range.len() != k {
            return Err(invalid());
        }
        let offset = buf.len().checked_sub(raw.len()).ok_or_else(invalid)?;
        Ok(Self {
            headers,
            history,
            range: (!range.is_empty()).then_some(range),
            prefix: manual.then_some(buf.get(..offset).ok_or_else(invalid)?),
        })
    }

    pub(super) fn manual(&self) -> bool {
        self.prefix.is_some()
    }

    pub(super) fn check(&self, pair: &VerifiedPair) -> io::Result<Option<Candidate>> {
        if pair.export_history() != Some((self.headers, self.history)) {
            return Err(invalid());
        }
        if let Some(prefix) = self.prefix {
            if prefix != metadata(pair, self.range)? {
                return Err(invalid());
            }
        }
        self.range
            .map(|raw| Candidate::remote(pair.header(), raw).map_err(io::Error::other))
            .transpose()
    }
}
