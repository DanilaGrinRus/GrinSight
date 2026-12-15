//! Sender only. Read a completed PIBD archive without locking it for writes.
//! A validated segment may contain spent siblings of live leaves. Collapse
//! those siblings and all fully spent subtrees to the canonical cover.
use super::*;
use crate::archive::{Collector, Wanted};
use grin_chain::txhashset::BitmapSegment;
use grin_core::{
    core::{Segment, TxKernel},
    ser::{self, DeserializationMode, ProtocolVersion, Readable},
};
use grin_util::secp::pedersen::RangeProof;
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

fn read<T: Readable>(mut body: &[u8]) -> io::Result<T> {
    let value = ser::deserialize(
        &mut body,
        ProtocolVersion::local(),
        DeserializationMode::default(),
    )
    .map_err(|_| invalid())?;
    if !body.is_empty() {
        return Err(invalid());
    }
    Ok(value)
}

/// Export only a completed and independently replayed `state.dat` under the
/// selected header. Never serves raw local files or caller-controlled paths.
pub fn pack_archive(
    dir: &Path,
    header: &BlockHeader,
    stop: &dyn Fn() -> bool,
) -> io::Result<Vec<u8>> {
    sizes(header)?;
    let path = dir.join(crate::store::FILE_NAME);
    let meta = std::fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() > 256 * 1024 * 1024 {
        return Err(invalid());
    }
    let mut file = BufReader::new(File::open(path)?);
    let mut prefix_bytes = [0; 48];
    file.read_exact(&mut prefix_bytes)?;
    if !prefix_bytes.starts_with(b"FLYSTA1\n") || prefix_bytes.get(8..) != prefix(header).get(8..) {
        return Err(invalid());
    }
    let mut collector = Collector::new(header.clone());
    let mut nodes = Vec::new();
    while collector.wanted() != Wanted::Nothing {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut head = [0; 5];
        file.read_exact(&mut head)?;
        let [kind, len @ ..] = head;
        let len = usize::try_from(u32::from_be_bytes(len)).map_err(|_| invalid())?;
        if len == 0 || len > 16 * 1024 * 1024 {
            return Err(invalid());
        }
        let mut body = vec![0; len];
        file.read_exact(&mut body)?;
        match kind {
            1 => {
                let (root, data) = body.split_first_chunk::<32>().ok_or_else(invalid)?;
                let segment = read::<BitmapSegment>(data)?
                    .into_segment()
                    .map_err(|_| invalid())?;
                collector
                    .add_bitmap(segment, Hash::from_vec(root))
                    .map_err(|_| invalid())?;
            }
            2 => {
                let segment = read::<Segment<OutputIdentifier>>(&body)?;
                if segment.id().height != collector.output_height()
                    && !collector.set_output_height(segment.id().height)
                {
                    return Err(invalid());
                }
                let taken = collector.take_output(segment).map_err(|_| invalid())?;
                let mut part: Vec<_> = taken
                    .hash_iter()
                    .chain(taken.leaf_iter().map(|(p, id)| (p, id.hash_with_index(p))))
                    .collect();
                part.sort_unstable_by_key(|(pos, _)| *pos);
                if nodes.len().saturating_add(part.len()) > MAX_BYTES / 32 {
                    return Err(invalid());
                }
                nodes.try_reserve(part.len()).map_err(|_| invalid())?;
                for (pos, hash) in part {
                    // A subtree covering a whole segment can reappear at
                    // multiple segment boundaries.
                    if nodes.last().is_none_or(|(last, _)| *last < pos) {
                        nodes.push((pos, hash));
                    }
                }
            }
            3 => collector
                .add_rangeproof_tail(read::<Segment<RangeProof>>(&body)?)
                .map_err(|_| invalid())?,
            4 => collector
                .add_kernel_tail(read::<Segment<TxKernel>>(&body)?)
                .map_err(|_| invalid())?,
            _ => return Err(invalid()),
        }
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid());
    }
    encode(&collector.finish().ok_or_else(invalid)?, &nodes, stop)
}

fn spent(top: u64, width: u64, nodes: &mut &[(u64, Hash)]) -> io::Result<Hash> {
    let (&(pos, hash), rest) = nodes.split_first().ok_or_else(invalid)?;
    if pos == top {
        *nodes = rest;
        return Ok(hash);
    }
    if pos > top || width <= 1 {
        return Err(invalid());
    }
    let left = spent(
        top.checked_sub(width).ok_or_else(invalid)?,
        width >> 1,
        nodes,
    )?;
    let right = spent(top.checked_sub(1).ok_or_else(invalid)?, width >> 1, nodes)?;
    Ok((left, right).hash_with_index(top))
}

pub(super) fn encode(
    state: &State,
    mut nodes: &[(u64, Hash)],
    stop: &dyn Fn() -> bool,
) -> io::Result<Vec<u8>> {
    let (_, bytes) = sizes(&state.header)?;
    let bitmap = state.bitmap.as_bitmap().map_err(|_| invalid())?;
    if bitmap.cardinality() > MAX_LIVE {
        return Err(invalid());
    }
    let mut result = prefix(&state.header);
    let mut bits = vec![0u8; bytes];
    for leaf in bitmap.iter() {
        let slot = usize::try_from(leaf >> 3).map_err(|_| invalid())?;
        *bits.get_mut(slot).ok_or_else(invalid)? |= 0x80 >> (leaf & 7);
    }
    result.extend_from_slice(&bits);
    for tree in [&state.rangeproofs, &state.kernels] {
        for (_, peak) in tree.peaks() {
            result.extend_from_slice(peak.as_bytes());
        }
    }
    let mut ids = state.unspent.iter();
    walk(&bitmap, state.header.output_mmr_size, |item| {
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match item {
            Item::Spent { top, width } => {
                let hash = spent(top, width, &mut nodes)?;
                result.extend_from_slice(hash.as_bytes());
            }
            Item::Live(pos) => {
                let (actual, id) = ids.next().ok_or_else(invalid)?;
                let (&(record, hash), rest) = nodes.split_first().ok_or_else(invalid)?;
                if *actual != pos || record != pos || hash != id.hash_with_index(pos) {
                    return Err(invalid());
                }
                nodes = rest;
                result.push(u8::from(id.is_coinbase()));
                result.extend_from_slice(&id.commit.0);
            }
        }
        if result.len() > MAX_BYTES {
            return Err(invalid());
        }
        Ok(())
    })?;
    if !nodes.is_empty() || ids.next().is_some() {
        return Err(invalid());
    }
    Ok(result)
}
