//! Candidate chunks survive interruptions, but only digests made during a
//! fresh GenesisVerifier pass are accepted by the subsequent kernel pass.
use super::{kernels::leaves, Failure, Result, Work};
use crate::node::{clock_ms, MAX_BATCH};
use fly_chain_headers::{genesis::GenesisVerifier, read_header, write_header, Net, MAX_HEADER_LEN};
use grin_core::core::{hash::Hashed, BlockHeader};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(super) struct Chunk {
    path: PathBuf,
    digest: [u8; 32],
}

fn encode(rows: &[BlockHeader]) -> Result<Vec<u8>> {
    if rows.is_empty() || rows.len() > MAX_BATCH {
        return Err(Failure("native_headers"));
    }
    let mut buf = Vec::new();
    for h in rows {
        let bytes = write_header(h).ok_or(Failure("native_headers"))?;
        let len = u16::try_from(bytes.len()).map_err(|_| Failure("native_headers"))?;
        buf.write_all(&len.to_be_bytes())?;
        buf.write_all(&bytes)?;
    }
    Ok(buf)
}

pub(super) fn read_one(input: &mut impl Read) -> Result<BlockHeader> {
    let mut len = [0; 2];
    input.read_exact(&mut len)?;
    let n = usize::from(u16::from_be_bytes(len));
    if n == 0 || n > MAX_HEADER_LEN {
        return Err(Failure("native_headers"));
    }
    let mut bytes = vec![0; n];
    input.read_exact(&mut bytes)?;
    read_header(&bytes).ok_or(Failure("native_headers"))
}

impl Chunk {
    pub(super) fn save(path: PathBuf, rows: &[BlockHeader]) -> Result<Self> {
        let bytes = encode(rows)?;
        super::atomic(&path, &bytes)?;
        Ok(Self {
            path,
            digest: Sha256::digest(&bytes).into(),
        })
    }

    fn open(path: &Path) -> Result<(Self, Vec<BlockHeader>)> {
        let limit = MAX_BATCH.saturating_mul(MAX_HEADER_LEN.saturating_add(2));
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(u64::try_from(limit.saturating_add(1)).map_err(|_| Failure("native_size"))?)
            .read_to_end(&mut bytes)?;
        if bytes.is_empty() || bytes.len() > limit {
            return Err(Failure("native_headers"));
        }
        let mut input = bytes.as_slice();
        let mut rows = Vec::new();
        while !input.is_empty() {
            if rows.len() >= MAX_BATCH {
                return Err(Failure("native_headers"));
            }
            rows.push(read_one(&mut input)?);
        }
        Ok((
            Self {
                path: path.to_owned(),
                digest: Sha256::digest(&bytes).into(),
            },
            rows,
        ))
    }

    pub(super) fn replay(&self) -> Result<Vec<BlockHeader>> {
        let (actual, rows) = Self::open(&self.path)?;
        if self.digest != actual.digest {
            return Err(Failure("native_cache_changed"));
        }
        Ok(rows)
    }
}

// Callers discard the whole candidate on an endpoint conflict. An ordinary
// invalid response must never advance the locator, even by one header.
pub(super) fn checked(
    previous: &GenesisVerifier,
    rows: &[BlockHeader],
    now: u64,
    h: &BlockHeader,
    a: &BlockHeader,
) -> Result<GenesisVerifier> {
    if rows.is_empty() {
        return Err(Failure("native_headers"));
    }
    let mut next = previous.clone();
    for item in previous.precheck(rows) {
        let row = item.header();
        leaves(row.output_mmr_size)?;
        leaves(row.kernel_mmr_size)?;
        next.push_checked(&item, now)
            .map_err(|_| Failure("native_headers"))?;
        if (row.height == h.height && row != h) || (row.height == a.height && row != a) {
            return Err(Failure("native_fork"));
        }
    }
    Ok(next)
}

pub(super) struct CheckedHeaders {
    pub chunks: Vec<Chunk>,
    pub sources: Vec<BlockHeader>,
}

pub(super) fn load(
    work: &Work,
    fresh: bool,
    avoid: &mut Option<std::net::SocketAddr>,
) -> Result<CheckedHeaders> {
    let h = &work.target.header;
    let a = &work.archive;
    let target = h.height.max(a.height);
    let mut verified = GenesisVerifier::new(Net::Main).map_err(|_| Failure("native_genesis"))?;
    if h.height == 0 || a.height == 0 || (h.height == a.height && h != a) {
        return Err(Failure("native_binding"));
    }
    let mut chunks = Vec::new();
    let mut sources = Vec::new();
    let source_heights = work.source_heights();
    while verified.tip().height < target {
        work.poll()?;
        let first = verified.tip().height.saturating_add(1);
        let path = work.root.join("headers").join(format!("{first}.headers"));
        let take = usize::try_from(target.saturating_sub(verified.tip().height))
            .unwrap_or(MAX_BATCH)
            .min(MAX_BATCH);
        let cached = if fresh { None } else { Chunk::open(&path).ok() };
        let accepted = if let Some((chunk, rows)) = cached.filter(|(_, rows)| rows.len() == take) {
            match checked(&verified, &rows, clock_ms() / 1000, h, a) {
                Ok(next) => Some((chunk, next, rows)),
                Err(Failure("native_fork")) => return Err(Failure("native_fork")),
                Err(_) => None,
            }
        } else {
            None
        };
        let (chunk, next, rows) = if let Some(accepted) = accepted {
            accepted
        } else {
            work.reason("native_download_headers");
            // Do not let a peer returning one valid header at a time turn
            // this bounded cache into millions of tiny files. Keep a single
            // chunk tentative until it is full or ends exactly at target.
            let mut next = verified.clone();
            let mut rows = Vec::with_capacity(take);
            while rows.len() < take {
                let next_height = next.tip().height.saturating_add(1);
                let answer = work.headers(next_height, next.tip().hash(), *avoid)?;
                let Some((peer, mut received)) = answer else {
                    continue;
                };
                received.truncate(take.saturating_sub(rows.len()));
                match checked(&next, &received, clock_ms() / 1000, h, a) {
                    Ok(candidate) => {
                        next = candidate;
                        rows.extend(received);
                    }
                    Err(Failure("native_fork")) => {
                        *avoid = peer;
                        return Err(Failure("native_fork"));
                    }
                    Err(_) if peer.is_none() => return Err(Failure("native_branch")),
                    Err(_) => *avoid = peer,
                }
            }
            work.poll()?;
            (Chunk::save(path, &rows)?, next, rows)
        };
        sources.extend(
            rows.into_iter()
                .filter(|row| source_heights.contains(&row.height)),
        );
        chunks.push(chunk);
        verified = next;
        work.update(|s| {
            s.headers = Some(verified.tip().height);
            s.reason = "native_headers";
        });
    }
    // A previously served A' can lie above both A and H. Reopen its
    // segments only if the current selected chain still names the source.
    let heights: Vec<_> = source_heights.into_iter().filter(|h| *h > target).collect();
    if !heights.is_empty() {
        sources.extend(work.ask(|reply| super::Need::Sources { heights, reply })?);
    }
    Ok(CheckedHeaders { chunks, sources })
}
