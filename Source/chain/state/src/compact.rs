//! Version 1 compact snapshots. No positions, indexes or subtree types come
//! from the wire. The authenticated bitmap and selected PMMR size determine
//! the exact sequence of 34-byte live identifiers and 32-byte spent hashes.
//! Range proof and kernel peaks are checked against the same selected header.
use crate::{
    archive::State,
    mmr::{Builder, MAX_SIZE},
};
use croaring::Bitmap;
use grin_chain::txhashset::BitmapAccumulator;
use grin_core::{
    core::{
        hash::{Hash, Hashed},
        pmmr, BlockHeader, OutputFeatures, OutputIdentifier,
    },
    ser::PMMRIndexHashable,
};
use grin_util::secp::{pedersen::Commitment, ContextFlag, Secp256k1};
use std::{
    io::{self, Read},
};

#[cfg(feature = "gs11")]
mod roll;
#[cfg(feature = "gs11")]
pub use roll::Snapshot;

mod export;
pub use export::pack_archive;

/// Independent ceiling for the complete payload. Unrelated to M3/M5 limits.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_LEAVES: u64 = 32 * 1024 * 1024;
const MAX_LIVE: u64 = 1_000_000;
const MAGIC: &[u8; 8] = b"GSCOMP01";

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn sizes(header: &BlockHeader) -> io::Result<(u64, usize)> {
    if header.version.0 < 3
        || [header.output_mmr_size, header.kernel_mmr_size]
            .into_iter()
            .any(|size| size == 0 || size > MAX_SIZE || pmmr::peak_map_height(size).1 != 0)
    {
        return Err(invalid());
    }
    let count = header.output_mmr_count();
    if count == 0 || count > MAX_LEAVES {
        return Err(invalid());
    }
    Ok((
        count,
        usize::try_from(count.div_ceil(8)).map_err(|_| invalid())?,
    ))
}

fn prefix(header: &BlockHeader) -> Vec<u8> {
    let mut result = MAGIC.to_vec();
    result.extend_from_slice(&header.height.to_be_bytes());
    result.extend_from_slice(header.hash().as_bytes());
    result
}

struct Reader<R>(R);
impl<R: Read> Reader<R> {
    fn take<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.0.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    fn peaks(&mut self, size: u64, root: Hash) -> io::Result<Builder> {
        let mut hashes = Vec::new();
        for _ in pmmr::peaks(size) {
            hashes.push(Hash::from_vec(&self.take::<32>()?));
        }
        Builder::from_peaks(size, &hashes)
            .filter(|tree| tree.root() == root)
            .ok_or_else(invalid)
    }
    fn bitmap(&mut self, leaves: u64, len: usize) -> io::Result<Bitmap> {
        let mut bitmap = Bitmap::new();
        let mut index = 0u32;
        let mut live = 0u64;
        for _ in 0..len {
            let [byte] = self.take()?;
            for shift in 0..8 {
                if byte & (0x80 >> shift) != 0 {
                    if u64::from(index) >= leaves || live >= MAX_LIVE {
                        return Err(invalid());
                    }
                    bitmap.add(index);
                    live = live.saturating_add(1);
                }
                index = index.checked_add(1).ok_or_else(invalid)?;
            }
        }
        if bitmap.cardinality() == 0 {
            return Err(invalid());
        }
        Ok(bitmap)
    }
}

#[derive(Clone, Copy)]
enum Item {
    Live(u64),
    Spent { top: u64, width: u64 },
}

// Descend at most log2(MAX_LEAVES) levels. The next live index advances
// exactly once per set bit, independently of which bytes were supplied.
fn walk(
    bitmap: &Bitmap,
    size: u64,
    mut emit: impl FnMut(Item) -> io::Result<()>,
) -> io::Result<()> {
    fn visit(
        start: u64,
        width: u64,
        live: &mut std::iter::Peekable<impl Iterator<Item = u32>>,
        emit: &mut impl FnMut(Item) -> io::Result<()>,
    ) -> io::Result<()> {
        let end = start.checked_add(width).ok_or_else(invalid)?;
        let pos = pmmr::insertion_to_pmmr_index(start);
        if live.peek().is_none_or(|leaf| u64::from(*leaf) >= end) {
            let top = pos
                .checked_add(width.saturating_sub(1).saturating_mul(2))
                .ok_or_else(invalid)?;
            return emit(Item::Spent { top, width });
        }
        if width == 1 {
            if live.next().map(u64::from) != Some(start) {
                return Err(invalid());
            }
            return emit(Item::Live(pos));
        }
        let half = width >> 1;
        visit(start, half, live, emit)?;
        visit(start.saturating_add(half), half, live, emit)
    }
    let mut live = bitmap.iter().peekable();
    let mut start = 0u64;
    for peak in pmmr::peaks(size) {
        let width = 1u64
            .checked_shl(
                u32::try_from(pmmr::bintree_postorder_height(peak)).map_err(|_| invalid())?,
            )
            .ok_or_else(invalid)?;
        visit(start, width, &mut live, &mut emit)?;
        start = start.checked_add(width).ok_or_else(invalid)?;
    }
    if live.next().is_some() || pmmr::insertion_to_pmmr_index(start) != size {
        return Err(invalid());
    }
    Ok(())
}

/// Verify a compact payload under a previously selected, verified header.
/// Never substitutes for proof verification, the sum check or the availability
/// of headers needed for maturity. Cancellation discards the whole candidate.
pub fn decode(header: &BlockHeader, bytes: &[u8], stop: &dyn Fn() -> bool) -> io::Result<State> {
    decode_stream(header, bytes, bytes.len(), stop)
}

/// Decode from a bounded source. Both paths use the same canonical traversal.
pub fn decode_stream(
    header: &BlockHeader,
    source: impl Read,
    size: usize,
    stop: &dyn Fn() -> bool,
) -> io::Result<State> {
    let (leaves, len) = sizes(header)?;
    if size > MAX_BYTES || stop() {
        return Err(invalid());
    }
    let mut reader = Reader(
        source.take(
            u64::try_from(size)
                .map_err(|_| invalid())?
                .saturating_add(1),
        ),
    );
    if reader.take::<48>()?.as_slice() != prefix(header) {
        return Err(invalid());
    }
    let bitmap = reader.bitmap(leaves, len)?;
    let rangeproofs = reader.peaks(header.output_mmr_size, header.range_proof_root)?;
    let kernels = reader.peaks(header.kernel_mmr_size, header.kernel_root)?;
    let count = usize::try_from(bitmap.cardinality()).map_err(|_| invalid())?;
    if size
        < count
            .saturating_mul(34)
            .saturating_add(len)
            .saturating_add(48)
    {
        return Err(invalid());
    }
    let mut unspent = Vec::new();
    unspent.try_reserve_exact(count).map_err(|_| invalid())?;
    let secp = Secp256k1::with_caps(ContextFlag::Commit);
    let mut outputs = Builder::new();
    walk(&bitmap, header.output_mmr_size, |item| {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match item {
            Item::Spent { top, .. } => outputs
                .push_subtree(top, Hash::from_vec(&reader.take::<32>()?))
                .map_err(|_| invalid())?,
            Item::Live(pos) => {
                let features = match reader.take::<1>()? {
                    [0] => OutputFeatures::Plain,
                    [1] => OutputFeatures::Coinbase,
                    _ => return Err(invalid()),
                };
                let raw: [u8; 33] = reader.take()?;
                let commit = Commitment(raw);
                if !matches!(raw.first(), Some(8 | 9))
                    || commit.to_pubkey(&secp).is_err()
                {
                    return Err(invalid());
                }
                let id = OutputIdentifier::new(features, &commit);
                if outputs.push_leaf(&id).map_err(|_| invalid())? != pos {
                    return Err(invalid());
                }
                unspent.push((pos, id));
            }
        }
        Ok(())
    })?;
    if reader.0.read(&mut [0])? != 0
        || reader.0.limit() != 1
        || unspent.len() != count
        || outputs.size() != header.output_mmr_size
    {
        return Err(invalid());
    }
    // Four bytes per entry instead of a second table of 33-byte keys.
    // Keep the original PMMR order, including feature flags.
    {
        let mut order = Vec::new();
        order.try_reserve_exact(count).map_err(|_| invalid())?;
        order.extend(0..u32::try_from(count).map_err(|_| invalid())?);
        let key = |i: u32| unspent.get(i as usize).map(|(_, id)| &id.commit.0);
        order.sort_unstable_by_key(|&i| key(i));
        let mut previous = None;
        for index in order {
            let current = key(index).ok_or_else(invalid)?;
            if previous == Some(current) {
                return Err(invalid());
            }
            previous = Some(current);
        }
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
    }
    let mut accumulator = BitmapAccumulator::new();
    accumulator
        .init(bitmap.iter().map(u64::from), leaves)
        .map_err(|_| invalid())?;
    if (outputs.root(), accumulator.root()).hash_with_index(outputs.size()) != header.output_root {
        return Err(invalid());
    }
    Ok(State {
        header: header.clone(),
        bitmap: accumulator,
        unspent,
        outputs,
        rangeproofs,
        kernels,
    })
}

#[cfg(test)]
mod tests;
