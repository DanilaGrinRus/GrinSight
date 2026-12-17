//! Restore missing headers between a verified journal and a compact start.
//! Keep peer data out of the journal until the entire gap has been validated
//! up to the exact retained header. Replay it using the normal bounded writer.
use super::{Answer, Node, TransferRun, DEADLINE};
use fly_chain_headers::{chain::HeaderChain, Net};
use gpu_point::anchor::Anchor;
use grin_core::core::{hash::Hashed, BlockHeader};
use std::{
    io,
    net::SocketAddr,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::node) struct Overlap {
    candidate: Option<Candidate>,
    retry: Option<(Instant, Option<SocketAddr>)>,
}

struct Candidate {
    chain: HeaderChain,
    _dir: tempfile::TempDir,
    target: BlockHeader,
    pending: Option<mpsc::Receiver<Answer>>,
}

impl Candidate {
    fn start(dir: &Path, anchor: &Anchor<'_>, target: &BlockHeader) -> io::Result<Self> {
        let record = anchor
            .verified_tip_record()
            .ok_or_else(|| io::Error::other("missing M3 context"))?;
        let temp = tempfile::Builder::new()
            .prefix("m3-overlap-")
            .tempdir_in(dir)?;
        let (chain, _) = HeaderChain::open(temp.path(), Net::Main, &record)
            .map_err(|_| io::Error::other("cannot stage M3 headers"))?;
        if chain.tip_header() != anchor.point().tip() || target.height <= chain.tip().height {
            return Err(io::Error::other("stale M3 gap"));
        }
        Ok(Self {
            chain,
            _dir: temp,
            target: target.clone(),
            pending: None,
        })
    }

    fn accept(&mut self, headers: Vec<BlockHeader>, now: u64) -> io::Result<()> {
        crate::bootstrap::overlap::extend(&mut self.chain, &self.target, headers, now)
    }

    fn request(&mut self, now: Instant, avoid: Vec<SocketAddr>) -> TransferRun {
        let (reply, rx) = mpsc::sync_channel(1);
        self.pending = Some(rx);
        TransferRun {
            locator: self.chain.tip_header().hash(),
            avoid,
            bytes: Default::default(),
            rows: Default::default(),
            reply,
            queued: now,
            deadline: super::later(now, DEADLINE),
            receiving: None,
        }
    }
}

impl Node {
    pub(in crate::node) fn tend_overlap(&mut self, now: Instant) {
        let Some(anchor) = self.gpu_point.anchor() else {
            return;
        };
        let target = &self.chain.start().anchor;
        let current = anchor.point().tip();
        if self.chain.net() != Net::Main
            || self.chain.switch_pending()
            || current.height >= target.height
        {
            self.overlap = Overlap::default();
            return;
        }
        let job = &mut self.overlap;
        if let Some(c) = job.candidate.as_ref() {
            if &c.target != target
                || c.chain.header_at(current.height).ok().flatten().as_ref() != Some(current)
            {
                *job = Overlap::default();
            }
        }
        if job.retry.is_some_and(|(when, _)| now < when) {
            return;
        }
        if job.candidate.is_none() {
            match Candidate::start(&self.data_dir, anchor, target) {
                Ok(candidate) => job.candidate = Some(candidate),
                Err(_) => {
                    job.retry = Some((super::later(now, DEADLINE), None));
                    return;
                }
            }
        }
        let Some(c) = job.candidate.as_mut() else {
            return;
        };
        if let Some(rx) = &c.pending {
            let response = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                answer => answer.ok().flatten(),
            };
            c.pending = None;
            let Some((peer, headers)) = response else {
                return;
            };
            if headers.is_empty() || c.accept(headers, super::super::clock_ms() / 1000).is_err() {
                // Do not persist a partial or divergent reply. A wrong
                // branch is detectable at the latest on reaching the target.
                job.candidate = None;
                job.retry = Some((super::later(now, Duration::from_secs(2)), Some(peer)));
                return;
            }
        }
        if c.chain.tip_header() == target {
            self.gpu_point
                .advance(&c.chain, super::super::clock_ms() / 1000);
            // Report readiness against the real selection only.
            self.gpu_point
                .advance(&self.chain, super::super::clock_ms() / 1000);
        } else if self.transfer_run.is_none() {
            let avoid = job
                .retry
                .take()
                .and_then(|(_, peer)| peer)
                .filter(|peer| self.links.iter().any(|link| link.addr != *peer))
                .into_iter()
                .collect();
            self.transfer_run = Some(c.request(now, avoid));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::{
        kernel_basis::public_fixture::{frame, NOW},
        zerorisk::RELEASE_RECEIPT,
    };
    use gpu_point::store::Store;
    use grin_core::core::Block;

    #[test]
    #[ignore = "requires downloaded public block H+1"]
    fn public_snapshot_m5_repair_checks_overlap_before_appending() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(&dir.path().join("anchor"))?;
        store.install_at(RELEASE_RECEIPT, NOW)?;
        let mut anchor = store.into_anchor(NOW)?;
        let base = anchor.point().tip().clone();
        let block: Block = frame(10, base.height + 1);
        let next = block.header;
        let mut different = next.clone();
        different.kernel_mmr_size += 1;
        let mut fork = Candidate::start(dir.path(), &anchor, &different)?;
        assert!(fork.accept(vec![next.clone()], NOW).is_err());
        let mut gap = Candidate::start(dir.path(), &anchor, &next)?;
        assert!(gap.accept(vec![base.clone()], NOW).is_err());
        let run = gap.request(Instant::now(), Vec::new());
        assert_eq!(run.locator, base.hash());
        gap.accept(vec![next.clone()], NOW)?;
        assert_eq!(anchor.point().tip(), &base);
        anchor.maintain_selected(&gap.chain, NOW)?;
        assert_eq!(anchor.point().tip(), &next);
        drop(anchor);
        let restored = Store::open(&dir.path().join("anchor"))?.into_anchor(NOW)?;
        assert_eq!(restored.point().tip(), &next);
        Ok(())
    }
}
