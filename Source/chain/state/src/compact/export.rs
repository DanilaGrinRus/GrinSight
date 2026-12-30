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
    let mut nodes = Vec::new();
    let state = collect(dir, header, stop, |record| {
        nodes.try_reserve(1).map_err(|_| invalid())?;
        nodes.push(record);
        Ok(())
    })?;
    encode(&state, &nodes, stop)
}

// Replay the original segments through the standard collector. The local
// roller spools the ordered cover to a private file rather than a large Vec.
pub(super) fn collect(
    dir: &Path,
    header: &BlockHeader,
    stop: &dyn Fn() -> bool,
    mut push: impl FnMut((u64, Hash)) -> io::Result<()>,
) -> io::Result<State> {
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
    let mut previous = None;
    let mut count = 0usize;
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
                if count.saturating_add(part.len()) > MAX_BYTES / 32 {
                    return Err(invalid());
                }
                for (pos, hash) in part {
                    // A subtree covering a whole segment can reappear at
                    // multiple segment boundaries.
                    if previous.is_none_or(|last| last < pos) {
                        push((pos, hash))?;
                        count = count.saturating_add(1);
                        previous = Some(pos);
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
    collector.finish().ok_or_else(invalid)
}

pub(super) fn spent(
    top: u64,
    width: u64,
    nodes: &mut impl FnMut() -> io::Result<(u64, Hash)>,
) -> io::Result<Hash> {
    let first = nodes()?;
    let (pos, hash) = fold(top, width, first, nodes)?;
    if pos == top { Ok(hash) } else { Err(invalid()) }
}
/// The hash at `top`, or that of a subtree around it: parts of a spent subtree
/// can be followed by its own hash, when the segments came from nodes that had
/// pruned differently. The larger hash stands for all of it.
fn fold(
    top: u64,
    width: u64,
    (pos, hash): (u64, Hash),
    nodes: &mut impl FnMut() -> io::Result<(u64, Hash)>,
) -> io::Result<(u64, Hash)> {
    if pos >= top {
        return Ok((pos, hash));
    }
    if width <= 1 {
        return Err(invalid());
    }
    let left_top = top.checked_sub(width).ok_or_else(invalid)?;
    let left = fold(left_top, width >> 1, (pos, hash), nodes)?;
    if left.0 != left_top {
        return if left.0 >= top { Ok(left) } else { Err(invalid()) };
    }
    let right_top = top.checked_sub(1).ok_or_else(invalid)?;
    let next = nodes()?;
    let right = fold(right_top, width >> 1, next, nodes)?;
    if right.0 != right_top {
        return Ok(right);
    }
    Ok((top, (left.1, right.1).hash_with_index(top)))
}

#[test]
fn a_larger_hash_after_its_parts_stands_for_all_of_them() {
    let hash = |n: u8| Hash::from_vec(&[n; 32]);
    let read = |list: &[(u64, u8)]| {
        let mut nodes = list.iter().map(|&(pos, n)| (pos, hash(n)));
        let result = spent(6, 4, &mut || nodes.next().ok_or_else(invalid));
        (result.ok(), nodes.count())
    };
    let whole = ((hash(1), hash(2)).hash_with_index(2), hash(5)).hash_with_index(6);
    // leaves 0 and 1 and the subtree at 5; the parent of the leaves after one of them
    assert_eq!(read(&[(0, 1), (1, 2), (5, 5)]), (Some(whole), 0));
    assert_eq!(read(&[(0, 1), (2, 7), (5, 5)]), (Some((hash(7), hash(5)).hash_with_index(6)), 0));
    // the hash of everything after the left half
    assert_eq!(read(&[(2, 7), (6, 9)]), (Some(hash(9)), 0));
    assert_eq!(read(&[(6, 9)]), (Some(hash(9)), 0));
    // a hash outside, and a position that is no root where it stands
    assert_eq!(read(&[(2, 7), (14, 9)]).0, None);
    assert_eq!(read(&[(0, 1), (4, 9)]).0, None);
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
                let hash = spent(top, width, &mut || {
                    let (v, rest) = nodes.split_first().ok_or_else(invalid)?;
                    nodes = rest;
                    Ok(*v)
                })?;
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
