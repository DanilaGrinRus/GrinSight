//! The bounded verifier state coupled to a checked index prefix.
use super::{index, invalid, read_frame, write_frame, Anchor, Replay};
use fly_chain_headers::{checkpoint, genesis::GenesisVerifier, hash_bytes, peaks::Peaks, Net};
use grin_core::{
    core::{hash::Hash, pmmr, BlockHeader},
    ser::PMMRIndexHashable,
};
use std::{
    collections::VecDeque,
    io::{self, Cursor, Read, Write},
};

const VERSION: u8 = 1;

pub(super) fn entry(header: &BlockHeader) -> index::Entry {
    let leaf = header.hash_with_index(pmmr::insertion_to_pmmr_index(header.height));
    let mut pmmr_leaf = [0; 32];
    pmmr_leaf.copy_from_slice(leaf.as_bytes());
    index::Entry {
        hash: hash_bytes(header),
        pmmr_leaf,
        total_work: header.total_difficulty().to_num(),
    }
}

fn read<const N: usize>(source: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn length(output: &mut impl Write, count: usize) -> io::Result<()> {
    let count = u32::try_from(count).map_err(|_| invalid("oversized genesis snapshot"))?;
    output.write_all(&count.to_be_bytes())
}

fn count(source: &mut impl Read, max: u64) -> io::Result<usize> {
    let count = u32::from_be_bytes(read(source)?);
    if u64::from(count) > max {
        return Err(invalid("invalid genesis snapshot count"));
    }
    usize::try_from(count).map_err(|_| invalid("invalid genesis snapshot count"))
}

pub(super) fn horizon() -> u64 {
    let interval = grin_core::global::txhashset_archive_interval().max(1);
    u64::from(grin_core::global::state_sync_threshold())
        .saturating_add(interval.saturating_mul(2))
        .saturating_add(grin_core::global::coinbase_maturity())
        .max(grin_core::consensus::DMA_WINDOW)
}

pub(super) fn encode(replay: &Replay) -> io::Result<Vec<u8>> {
    let mut bytes = vec![VERSION];
    bytes.write_all(&replay.before_tail.leaves().to_be_bytes())?;
    length(&mut bytes, replay.before_tail.hashes().len())?;
    for hash in replay.before_tail.hashes() {
        bytes.write_all(hash.as_bytes())?;
    }
    length(&mut bytes, replay.tail.len())?;
    for header in &replay.tail {
        write_frame(&mut bytes, header)?;
    }
    length(&mut bytes, replay.anchors.len())?;
    for anchor in &replay.anchors {
        bytes.write_all(&anchor.height.to_be_bytes())?;
        length(&mut bytes, anchor.bytes.len())?;
        bytes.write_all(&anchor.bytes)?;
    }
    Ok(bytes)
}

fn verify_entry(index: &mut index::Index, header: &BlockHeader) -> io::Result<()> {
    if index.at(header.height)? != entry(header) {
        return Err(invalid("genesis snapshot header disagrees with the index"));
    }
    Ok(())
}

pub(super) fn restore(net: Net, index: &mut index::Index, bytes: &[u8]) -> io::Result<Replay> {
    let mut source = Cursor::new(bytes);
    if read::<1>(&mut source)? != [VERSION] {
        return Err(invalid("unsupported genesis snapshot version"));
    }
    net.enter();
    let before = u64::from_be_bytes(read(&mut source)?);
    let mut hashes = Vec::new();
    for _ in 0..count(&mut source, 64)? {
        hashes.push(Hash::from_vec(&read::<32>(&mut source)?));
    }
    let before_tail =
        Peaks::from_parts(before, hashes).map_err(|_| invalid("invalid genesis frontier"))?;
    let mut headers = Vec::new();
    for _ in 0..count(&mut source, horizon().saturating_add(1))? {
        let (header, _) =
            read_frame(&mut source)?.ok_or_else(|| invalid("missing genesis snapshot header"))?;
        verify_entry(index, &header)?;
        headers.push(header);
    }
    let tip = headers
        .last()
        .ok_or_else(|| invalid("empty genesis snapshot"))?;
    if tip.height.checked_add(1) != Some(index.len()) || entry(tip) != index.last() {
        return Err(invalid("genesis snapshot tip disagrees with the index"));
    }
    let predecessor = before
        .checked_sub(1)
        .map(|height| index.at(height))
        .transpose()?;
    if let Some(row) = predecessor {
        if headers
            .first()
            .is_none_or(|header| header.prev_hash.as_bytes() != row.hash)
        {
            return Err(invalid(
                "first genesis snapshot header does not follow the index",
            ));
        }
    }
    let verifier = GenesisVerifier::resume_local(
        net,
        &headers,
        before_tail.clone(),
        predecessor.map(|r| r.total_work),
    )
    .map_err(|_| invalid("invalid saved genesis verifier"))?;
    let interval = grin_core::global::txhashset_archive_interval().max(1);
    // A snapshot resumed from an older build can have archive-aligned
    // anchors followed by maturity-aligned anchors. Where the two grids
    // differ, the one shorter gap at the boundary can add one entry.
    let extra = u64::from(!super::maturity_anchor_height(0, interval));
    let max_anchors = horizon()
        .checked_div(interval)
        .unwrap_or(0)
        .saturating_add(1)
        .saturating_add(extra);
    let mut anchors = VecDeque::<Anchor>::new();
    for _ in 0..count(&mut source, max_anchors)? {
        let height = u64::from_be_bytes(read(&mut source)?);
        let max = u64::try_from(checkpoint::MAX_RECORD_LEN).unwrap_or(u64::MAX);
        let mut raw = vec![0; count(&mut source, max)?];
        source.read_exact(&mut raw)?;
        let point = checkpoint::read_local_anchor(&raw, net)
            .map_err(|_| invalid("invalid genesis snapshot anchor"))?;
        if point.height() != height
            || !(before..=tip.height).contains(&height)
            || !(height.is_multiple_of(interval) || super::maturity_anchor_height(height, interval))
            || anchors.back().is_some_and(|prior| prior.height >= height)
        {
            return Err(invalid("misplaced genesis snapshot anchor"));
        }
        verify_entry(index, &point.anchor)?;
        verify_entry(index, &point.prev)?;
        anchors.push_back(Anchor { height, bytes: raw });
    }
    if Some(source.position()) != u64::try_from(bytes.len()).ok() {
        return Err(invalid("trailing genesis verifier data"));
    }
    Ok(Replay {
        verifier,
        net,
        anchors,
        tail: headers.into(),
        before_tail,
        end: 0,
    })
}
