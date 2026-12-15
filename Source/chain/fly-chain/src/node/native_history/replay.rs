//! Read complete authenticated segments, never pruning a block at either
//! a network or signature-batch boundary. Above A only use applied bodies.
use super::{
    headers::{self, CheckedHeaders},
    kernels::{leaves, Frontier},
    Failure, Need, Requests, Result, Work,
};
use fly_chain_headers::hash_bytes;
use grin_chain::pibd_params::KERNEL_SEGMENT_HEIGHT;
use grin_core::core::{pmmr, BlockHeader, Segment, TxKernel};
use serde_json::json;
use std::{
    collections::{HashSet, VecDeque},
    fs,
};

#[derive(Default)]
pub(super) struct Pieces {
    pub next: u64,
    piece: VecDeque<(u64, TxKernel)>,
}

impl Pieces {
    pub(super) fn take(
        &mut self,
        n: usize,
        mut fetch: impl FnMut(u64) -> Result<Segment<TxKernel>>,
    ) -> Result<Vec<TxKernel>> {
        let mut result = Vec::with_capacity(n);
        while result.len() < n {
            if self.piece.is_empty() {
                let index = self.next >> KERNEL_SEGMENT_HEIGHT;
                let segment = fetch(index)?;
                if segment.id().height != KERNEL_SEGMENT_HEIGHT || segment.id().idx != index {
                    return Err(Failure("native_segment"));
                }
                let skip = self.next.saturating_sub(index << KERNEL_SEGMENT_HEIGHT);
                self.piece = segment
                    .leaf_iter()
                    .skip(usize::try_from(skip).map_err(|_| Failure("native_size"))?)
                    .map(|(pos, k)| (pos, *k))
                    .collect();
            }
            let (pos, kernel) = self.piece.pop_front().ok_or(Failure("native_segment"))?;
            if pos != pmmr::insertion_to_pmmr_index(self.next) {
                return Err(Failure("native_position"));
            }
            self.next = self.next.checked_add(1).ok_or(Failure("native_size"))?;
            result.push(kernel);
        }
        Ok(result)
    }
}

impl Work {
    // Directory names are hints. Only full headers from the new, independent
    // replay can authenticate a proof retained under a previous archive.
    pub(super) fn source_heights(&self) -> HashSet<u64> {
        fs::read_dir(self.root.join("segments"))
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                entry
                    .ok()?
                    .file_name()
                    .to_str()?
                    .split_once('-')?
                    .0
                    .parse()
                    .ok()
            })
            .take(128)
            .collect()
    }

    fn segment(
        &self,
        disk: &Requests,
        sources: &[BlockHeader],
        index: u64,
        last: u64,
    ) -> Result<Segment<TxKernel>> {
        if index > last {
            return Err(Failure("native_segment"));
        }
        let end = index
            .saturating_add(1)
            .checked_shl(u32::from(KERNEL_SEGMENT_HEIGHT))
            .ok_or(Failure("native_size"))?
            .min(leaves(self.archive.kernel_mmr_size)?);
        if let Some(piece) = std::iter::once(&self.archive)
            .chain(
                sources
                    .iter()
                    .rev()
                    .filter(|h| h.height != self.archive.height),
            )
            .filter(|header| pmmr::n_leaves(header.kernel_mmr_size) >= end)
            .find_map(|header| disk.read(header, index))
        {
            return Ok(piece);
        }
        self.reason("native_download_kernels");
        self.ask(|reply| Need::Segment { index, last, reply })
    }

    fn cursor(&self, frontier: &Frontier) -> Result<()> {
        self.poll()?;
        let prefix = frontier.tip.as_ref().ok_or(Failure("native_incomplete"))?;
        let entry = |h: &BlockHeader| json!({ "height":h.height, "hash":hash_bytes(h) });
        let generation = self
            .status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation;
        let progress = json!({
            "network":"Mainnet", "pair":entry(&self.target.header), "archive":entry(&self.archive),
            "generation":generation,
            "prefix":entry(prefix), "kernels":frontier.count, "size":prefix.kernel_mmr_size,
            "root":prefix.kernel_root.as_bytes(), "individual":self.individual
        });
        super::atomic(
            &self.root.join("prefix.json"),
            progress.to_string().as_bytes(),
        )?;
        Ok(())
    }

    fn replay(&self, verified: CheckedHeaders) -> Result<()> {
        let target = &self.target;
        let a = &self.archive;
        let last = leaves(a.kernel_mmr_size)?.saturating_sub(1) >> KERNEL_SEGMENT_HEIGHT;
        let disk = Requests::new(self.root.join("segments"));
        let mut pieces = Pieces::default();
        let mut state = Frontier::default();
        let mut suffix = VecDeque::new();
        let mut previous = 0;
        let mut sealed = false;
        let mut matched_archive = false;
        let genesis = grin_core::genesis::genesis_main().header;
        let mut initial = Some(genesis);
        for chunk in verified.chunks {
            self.poll()?;
            let rows = chunk.replay()?;
            for header in initial.take().into_iter().chain(rows) {
                self.poll()?;
                let height = header.height;
                let n = state.needed(&header)?;
                let kernels = if height <= a.height {
                    pieces.take(n, |index| {
                        self.segment(&disk, &verified.sources, index, last)
                    })?
                } else {
                    if suffix.is_empty() {
                        self.reason("native_blocks");
                        suffix = self
                            .ask(|reply| Need::Blocks {
                                first: height,
                                last: target.header.height,
                                reply,
                            })??
                            .into();
                    }
                    let (block, rows) = suffix.pop_front().ok_or(Failure("native_storage"))?;
                    if block != header {
                        return Err(Failure("native_branch"));
                    }
                    rows
                };
                state.apply(header, &kernels, self.individual)?;
                if height == target.header.height {
                    state.seal(target)?;
                    sealed = true;
                }
                if height == a.height {
                    if state.tip.as_ref() != Some(a) || pieces.next != leaves(a.kernel_mmr_size)? {
                        return Err(Failure("native_branch"));
                    }
                    state.flush()?;
                    matched_archive = true;
                }
                self.update(|s| {
                    s.reason = "native_roots";
                    s.roots = Some(height);
                    s.kernels = state.count;
                    s.m5 = sealed;
                });
                if state.count.saturating_sub(previous) >= 4096 {
                    self.cursor(&state)?;
                    previous = state.count;
                }
            }
        }
        if !sealed
            || !matched_archive
            || !suffix.is_empty()
            || state.tip.as_ref().map(|h| h.height) != Some(a.height.max(target.header.height))
        {
            return Err(Failure("native_incomplete"));
        }
        self.cursor(&state)
    }

    pub(super) fn run(&self) -> Result<()> {
        let mut fresh = false;
        let mut avoid = None;
        let verified = loop {
            match headers::load(self, fresh, &mut avoid) {
                Ok(history) => break history,
                Err(Failure("native_fork")) => {
                    self.poll()?;
                    self.update(|s| {
                        s.reason = "native_fork";
                        s.headers = None;
                    });
                    // No checkpoint on a different fork is an acceptable
                    // restart. Obtain a new candidate from genesis.
                    fresh = true;
                }
                Err(error) => return Err(error),
            }
        };
        self.reason("native_roots");
        let result = self.replay(verified);
        if result.is_err() {
            self.update(|s| s.failed_at = Some(s.roots.map_or(0, |h| h.saturating_add(1))));
        }
        result
    }
}
