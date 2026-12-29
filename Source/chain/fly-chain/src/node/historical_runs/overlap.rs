//! A chain can begin above the block of the point: a starting point of the
//! owner, or a history checked from genesis here and then shortened. The
//! headers between the built-in record and that start are then collected
//! aside. They count only once they end in exactly the retained header.
//!
//! They stay in a folder of the profile, checked anew at each start, so that
//! a silent node or a restart costs one request and not all of them.
use super::{Answer, Node, TransferRun, DEADLINE};
use crate::{files::exists, node::base::check_directory};
use fly_chain_headers::{chain::{HeaderChain, OpenError}, Net};
use grin_core::core::{hash::Hashed, BlockHeader};
use std::{
    io,
    net::SocketAddr,
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const DIR: &str = "point-bridge-v1";
/// So many useless answers in a row, and what is here is taken for another
/// branch, which no honest node continues.
const DEAD_END: u8 = 8;

#[derive(Default)]
pub(in crate::node) struct Overlap {
    candidate: Option<Candidate>,
    /// Reading the folder takes seconds and is done beside the node.
    opening: Option<(BlockHeader, mpsc::Receiver<io::Result<Candidate>>)>,
    retry: Option<(Instant, Option<SocketAddr>)>,
    /// The folder leads nowhere.
    discard: bool,
}

struct Candidate {
    chain: HeaderChain,
    target: BlockHeader,
    pending: Option<mpsc::Receiver<Answer>>,
    useless: u8,
}

impl Candidate {
    fn start(root: &Path, record: &[u8], target: &BlockHeader, discard: bool) -> io::Result<Self> {
        let dir = root.join(DIR);
        if exists(&dir)? {
            check_directory(&dir)?;
        }
        // `None`: what is there is of no use. A folder in use or a failing disk
        // says nothing about it.
        let open = || match HeaderChain::open(&dir, Net::Main, record) {
            Ok((chain, _)) => Ok(Some(chain).filter(|chain| {
                chain.tip().height < target.height || chain.tip_header() == target
            })),
            Err(OpenError::OtherStart) => Ok(None),
            Err(OpenError::Io(io::ErrorKind::InvalidData)) => Ok(None),
            Err(_) => Err(io::Error::other("the headers before this chain cannot be opened now")),
        };
        let mut chain = if discard { None } else { open()? };
        if chain.is_none() {
            if exists(&dir)? {
                std::fs::remove_dir_all(&dir)?;
            }
            chain = open()?;
        }
        let chain = chain.ok_or_else(|| io::Error::other("no headers can be collected before this chain"))?;
        Ok(Self { chain, target: target.clone(), pending: None, useless: 0 })
    }

    /// Whether the headers were of use. What was checked before stays.
    fn accept(&mut self, headers: Vec<BlockHeader>, now: u64) -> bool {
        let had = self.chain.tip().height;
        let good = crate::bootstrap::overlap::extend(&mut self.chain, &self.target, headers, now).is_ok();
        if good && self.chain.tip().height > had {
            self.useless = 0;
            return true;
        }
        self.useless = self.useless.saturating_add(1);
        false
    }

    /// At or past the height of the target without being it, or stuck.
    fn dead_end(&self) -> bool {
        self.useless >= DEAD_END || self.chain.switch_pending()
            || (self.chain.tip().height >= self.target.height && self.chain.tip_header() != &self.target)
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

impl Overlap {
    /// Starts to read the folder, or takes what came of it.
    fn open(&mut self, root: &Path, target: &BlockHeader, now: Instant) {
        if let Some((wanted, inbox)) = &self.opening {
            let result = match inbox.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err(io::ErrorKind::Interrupted.into()),
                Ok(result) => result,
            };
            let current = wanted == target;
            self.opening = None;
            match result {
                Ok(candidate) if current => {
                    self.candidate = Some(candidate);
                    self.discard = false;
                }
                Ok(_) => {}
                Err(_) => self.retry = Some((super::later(now, DEADLINE), None)),
            }
            return;
        }
        let Some(record) = fly_chain_headers::baked_point(Net::Main).map(|point| point.record) else {
            return;
        };
        let (send, inbox) = mpsc::sync_channel(1);
        let (root, wanted, discard) = (root.to_owned(), target.clone(), self.discard);
        let started = thread::Builder::new().name("point-bridge".into()).spawn(move || {
            let _ = send.send(Candidate::start(&root, record, &wanted, discard));
        });
        if started.is_ok() {
            self.opening = Some((target.clone(), inbox));
        } else {
            self.retry = Some((super::later(now, DEADLINE), None));
        }
    }
}

impl Node {
    pub(in crate::node) fn tend_overlap(&mut self, now: Instant) {
        let clock = super::super::clock_ms() / 1000;
        if self.chain.net() != Net::Main
            || self.chain.switch_pending()
            || !self.gpu_point.needs_bridge(&self.chain, clock)
        {
            // what was collected waits in its folder
            self.overlap = Overlap::default();
            return;
        }
        let target = &self.chain.start().anchor;
        let job = &mut self.overlap;
        if job.candidate.as_ref().is_some_and(|c| &c.target != target) {
            job.candidate = None;
        }
        if job.retry.is_some_and(|(when, _)| now < when) {
            return;
        }
        if job.candidate.is_none() {
            // a bridge to an earlier start of this chain holds the same folder
            self.gpu_point.drop_bridge();
            return job.open(&self.data_dir, target, now);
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
            if !c.accept(headers, super::super::clock_ms() / 1000) {
                job.discard = c.dead_end();
                if job.discard {
                    job.candidate = None;
                }
                job.retry = Some((super::later(now, Duration::from_secs(2)), Some(peer)));
                return;
            }
        }
        if c.chain.tip_header() == target {
            if let Some(done) = job.candidate.take() {
                self.gpu_point.set_bridge(done.chain);
                self.gpu_point.advance(&self.chain, clock);
            }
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
    use crate::node::kernel_basis::public_fixture::{older, NOW};
    use fly_chain_headers::Net;

    fn next(record: &[u8]) -> BlockHeader {
        // any header that is not on the chain of the record will do
        let (chain, _) = HeaderChain::open(tempfile::tempdir().unwrap().path(), Net::Main, record).unwrap();
        let mut target = chain.tip_header().clone();
        target.height += 600;
        target
    }

    #[test]
    fn a_useless_answer_keeps_the_folder_and_only_a_dead_end_empties_it() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let base = older();
        let target = next(base.record());
        let mut c = Candidate::start(root.path(), base.record(), &target, false)?;
        for turn in 1..=DEAD_END {
            assert!(!c.accept(Vec::new(), NOW) && !c.accept_wrong(base.header()));
            assert_eq!(c.dead_end(), turn * 2 >= DEAD_END);
            if c.dead_end() { break; }
        }
        assert_eq!(c.chain.tip_header(), base.header());
        // in use while the candidate lives: left alone, and found again later
        let mark = root.path().join(DIR).join("mark");
        std::fs::write(&mark, b"kept")?;
        assert!(Candidate::start(root.path(), base.record(), &target, false).is_err() && mark.exists());
        drop(c);
        drop(Candidate::start(root.path(), base.record(), &target, false)?);
        assert!(mark.exists());
        drop(Candidate::start(root.path(), base.record(), &target, true)?);
        assert!(!mark.exists());
        // a start at or below the record has no headers before it
        assert!(Candidate::start(root.path(), base.record(), &{ let mut low = target; low.height = 5; low }, false).is_err());
        Ok(())
    }

    impl Candidate {
        fn accept_wrong(&mut self, header: &BlockHeader) -> bool {
            self.accept(vec![header.clone()], NOW)
        }
    }

    #[test]
    #[ignore = "requires the public Mainnet headers after 4,144,219"]
    fn headers_before_the_chain_count_only_when_they_end_in_its_start() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let base = older();
        let kit = tempfile::tempdir()?;
        let (_, chain) = crate::node::kernel_basis::public_fixture::selected(kit.path());
        let next = chain.header_at(base.header().height + 1)?.ok_or(io::ErrorKind::NotFound)?;
        let mut different = next.clone();
        different.kernel_mmr_size += 1;
        let mut fork = Candidate::start(dir.path(), base.record(), &different, false)?;
        assert!(!fork.accept(vec![next.clone()], NOW) && fork.dead_end());
        drop(fork);
        let mut gap = Candidate::start(dir.path(), base.record(), &next, true)?;
        assert!(!gap.accept(vec![base.header().clone()], NOW) && !gap.dead_end());
        let run = gap.request(Instant::now(), Vec::new());
        assert_eq!(run.locator, base.header().hash());
        assert!(gap.accept(vec![next.clone()], NOW));
        drop(gap);
        let again = Candidate::start(dir.path(), base.record(), &next, false)?;
        assert_eq!(again.chain.tip_header(), &next, "nothing is asked for twice");
        Ok(())
    }
}
