//! Following the chain with blocks: from the archive header, where the
//! state was collected, to the tip of the verified header chain.
//!
//! Blocks are asked for by the hash of their verified header, a few ahead.
//! Each one is applied to the state under that header - the node's block
//! check, then the roots - and written down. When the header chain moves to
//! another branch, the blocks that are no longer on it are taken back.
//!
//! From what has been applied the wallet is answered: the block after its
//! position, or how far to go back, or where to start over.
use crate::schedule::{Schedule, PER_PEER};
use fly_chain_headers::chain::HeaderChain;
use fly_chain_headers::hash_bytes;
use fly_chain_state::advance::{Live, Rejected};
use fly_chain_state::archive::State;
use fly_chain_state::tally::{Basis, Failure};
use fly_chain_state::blocks::{AddError, Blocks, BlocksError, Reopened};
use fly_paycore_chain_port::{BlockFacts, OutputFact, Step, Tip, Unknown};
use grin_core::core::{pmmr, Block, BlockHeader, CommitWrapper, OutputFeatures};
mod buffer;
pub(crate) use buffer::BodyQueue;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Instant;

/// At this distance, keep looking for additional bulk peers.
pub const WINDOW: u64 = 16;
/// Most requests for blocks at one time.
const MAX_WINDOW: u64 = 128;
/// How far ahead of the state checked blocks may wait for their turn. While the
/// state itself still comes, all of the blocks after it can be fetched and checked:
/// there are up to some 3600 of them. The memory they take has a limit of its own.
const AHEAD: u64 = 4096;
/// Ready blocks are applied for this long before the program looks at its nodes again.
const APPLY_FOR: std::time::Duration = std::time::Duration::from_millis(150);

pub(crate) fn window(peers: usize) -> u64 {
    u64::try_from(peers.saturating_mul(PER_PEER)).unwrap_or(MAX_WINDOW).min(MAX_WINDOW)
}

/// What became of a block that arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Got {
    /// It was applied, or it is the block of a verified header and waits
    /// for its turn.
    Taken,
    /// Nobody had asked this peer for it.
    Unasked,
    /// The same, and this peer has now sent too many of these in a row.
    Pushy,
    /// This peer sent a block that failed validation. It may have been buffered.
    Invalid(SocketAddr),
    /// The local maturity boundary for this height is unavailable.
    MaturityUnknown(u64),
}

/// The state, the blocks that led to it, and the requests for more.
pub struct Follow {
    generation: u64,
    pub(crate) sum_error: Option<Failure>,
    sum_retry_at: Option<Instant>,
    continue_sums: bool,
    // Failure at L+1 is independent of the replay result at L.
    failed_extension: Option<(Box<BlockHeader>, Option<Basis>)>,
    pub(crate) sum_settled: bool,
    blocks: Blocks,
    pub(crate) queue: BodyQueue,
    reopened: Reopened,
    rewind_failed: bool,
    sync_failed: bool,
    read_retry_at: Option<Instant>,
    /// The height of a block that was refused, and why.
    refused: Option<(u64, Rejected)>,
}

/// The heights to have asked for when the state is at `at` and the header
/// chain at `tip`: the first that are still missing, as many as the peers may be asked for.
fn ask_ahead(at: u64, tip: u64, capacity: u64, waiting: impl Fn(u64) -> bool) -> Vec<u64> {
    let first = at.saturating_add(1);
    let end = first.saturating_add(AHEAD).min(tip.saturating_add(1));
    (first..end).filter(|height| !waiting(*height)).take(usize::try_from(capacity).unwrap_or(usize::MAX)).collect()
}

/// Keep the window bounded even when a slow peer is being probed.
fn asks(schedule: &mut Schedule<u64>, now: Instant, at: u64, tip: u64, waiting: impl Fn(u64) -> bool, peers: &[SocketAddr], capacity: u64) -> Vec<(SocketAddr, u64)> {
    let wanted = ask_ahead(at, tip, capacity, waiting);
    schedule.body_plan(now, &wanted, peers)
}

/// The header of the verified chain at `height`.
fn verified(chain: &HeaderChain, height: u64) -> Option<BlockHeader> {
    chain.header_at(height).ok().flatten()
}

/// What a block gives the wallet. `before` is the header of the block
/// before it: its output MMR ends where this block's outputs begin.
fn facts(block: &Block, before: &BlockHeader) -> Option<BlockFacts> {
    let first = before.output_mmr_count();
    let mut outputs = Vec::with_capacity(block.outputs().len());
    for (index, output) in block.outputs().iter().enumerate() {
        let proof = output.proof();
        outputs.push(OutputFact {
            commit: output.commitment().0,
            proof: proof.proof.get(..proof.plen)?.to_vec(),
            pos: pmmr::insertion_to_pmmr_index(first.checked_add(u64::try_from(index).ok()?)?),
            coinbase: output.features() == OutputFeatures::Coinbase,
        });
    }
    let inputs: Vec<CommitWrapper> = block.inputs().into();
    let facts = BlockFacts {
        height: block.header.height,
        hash: hash_bytes(&block.header),
        outputs,
        inputs: inputs.iter().map(|input| input.commitment().0).collect(),
        kernels: block.kernels().iter().map(|kernel| kernel.excess.0).collect(),
    };
    facts.within_limits().then_some(facts)
}

impl Follow {
    /// Open the file of blocks in `dir` for the state collected at the
    /// archive header, and apply what it holds under the verified headers.
    /// A file for another archive header is started over: its blocks lead
    /// to a state that is not this one.
    pub fn open(dir: &Path, state: State, chain: &HeaderChain) -> Result<Follow, BlocksError> {
        Self::open_with_state(dir, || Ok(state), chain, [None; 3])
    }

    pub(crate) fn open_with_state(
        dir: &Path,
        state: impl FnOnce() -> Result<State, BlocksError>,
        chain: &HeaderChain,
        range_heights: [Option<u64>; 3],
    ) -> Result<Follow, BlocksError> {
        Self::open_by(dir, state, chain.net(), |height| chain.header_at(height), range_heights)
    }

    pub(crate) fn open_by(
        dir: &Path,
        state: impl FnOnce() -> Result<State, BlocksError>,
        net: fly_chain_headers::Net,
        verified: impl Fn(u64) -> std::io::Result<Option<BlockHeader>>,
        range_heights: [Option<u64>; 3],
    ) -> Result<Follow, BlocksError> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let workers = (net == fly_chain_headers::Net::Main).then(|| {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        });
        let (blocks, reopened) = Blocks::open_with_ranges(dir, state, true, verified, workers, range_heights)?;
        Ok(Follow {
            generation: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            sum_error: None,
            sum_retry_at: None,
            failed_extension: None,
            sum_settled: false,
            continue_sums: false,
            blocks,
            queue: BodyQueue::new(dir, net),
            reopened,
            rewind_failed: false,
            sync_failed: false,
            read_retry_at: None,
            refused: None,
        })
    }

    pub(crate) fn range_bitmap(&self, header: &BlockHeader) -> Option<&fly_chain_state::Bitmap> {
        self.blocks.range_bitmap(header)
    }

    pub(crate) fn generation(&self) -> u64 { self.generation }

    pub(crate) fn durable(&self) -> bool { self.blocks.durable() && !self.file_trouble() }

    pub(crate) fn sum_failure(&self) -> Option<Failure> {
        self.sum_error.or_else(|| self.failed_extension.as_ref().map(|_| Failure::Mismatch))
    }

    pub(crate) fn failed_sum_header(&self) -> Option<&BlockHeader> {
        self.failed_extension.as_ref().map(|(header, _)| header.as_ref())
    }

    pub(crate) fn take_sum_continuation(&mut self) -> bool {
        std::mem::take(&mut self.continue_sums)
    }

    pub(crate) fn check_sums(&mut self, basis: &Basis) -> bool {
        self.check_sum_batch(basis, 128)
    }

    fn check_sum_batch(&mut self, basis: &Basis, budget: usize) -> bool {
        self.continue_sums = false;
        let now = Instant::now();
        if self.sum_retry_at.is_some_and(|retry| now < retry) {
            return false;
        }
        let before = self.blocks.sum_replay_height();
        let result = self.blocks.check_sums(basis, budget);
        // Do not poll a pending archive job or bypass a storage backoff.
        self.continue_sums = result == Ok(false) && self.blocks.sum_replay_height() > before;
        self.sum_error = result.as_ref().err().copied();
        self.sum_retry_at = match self.sum_error {
            Some(Failure::Storage) => now.checked_add(crate::state::STORAGE_RETRY),
            _ => None,
        };
        result == Ok(true) && self.failed_extension.is_none()
    }

    fn extension_blocked(&mut self, chain: &HeaderChain) -> bool {
        let Some((header, basis)) = &self.failed_extension else {
            return false;
        };
        // A read failure is not proof of a reorg. Keep the fault visible.
        match chain.header_at(header.height) {
            Err(_) => true,
            Ok(selected) if selected.as_ref() == Some(header.as_ref()) => {
                self.live().sum_basis() == basis.as_ref()
            }
            Ok(_) => {
                self.failed_extension = None;
                false
            }
        }
    }

    /// The header the state is at.
    pub fn header(&self) -> &BlockHeader {
        self.blocks.live().header()
    }

    /// Whether the applied state still belongs to the current header chain.
    pub(crate) fn on_chain(&self, chain: &HeaderChain) -> bool {
        chain.hash_at(self.header().height) == Some(hash_bytes(self.header()))
    }

    /// The state the blocks have led to.
    pub fn live(&self) -> &Live {
        self.blocks.live()
    }

    /// Height of the archive header.
    pub fn base(&self) -> u64 {
        self.blocks.base().height
    }

    pub(crate) fn archive_tip(&self) -> Tip {
        let base = self.blocks.base();
        Tip { height: base.height, hash: hash_bytes(base) }
    }

    /// How many outputs are unspent.
    pub fn unspent(&self) -> usize {
        self.blocks.live().unspent_count()
    }

    /// What the file held when it was opened.
    pub fn reopened(&self) -> Reopened {
        self.reopened
    }

    /// Length of the file.
    pub fn file_len(&self) -> u64 {
        self.blocks.file_len()
    }

    /// Whether a block could not be written to the file.
    pub fn file_trouble(&self) -> bool {
        self.rewind_failed || self.sync_failed || self.queue.write_stalled() || self.queue.storage_trouble
    }

    pub(crate) fn body_read_pending(&self) -> bool {
        self.read_retry_at.is_some() && !self.queue.write_stalled()
    }

    /// The last block that was refused: its height and why.
    pub fn refused(&self) -> Option<(u64, Rejected)> {
        self.refused
    }

    /// Take back the blocks that are not on the verified chain any more.
    /// Returns how many.
    pub fn rewind(&mut self, chain: &HeaderChain) -> u64 {
        if self.rewind_failed {
            // A previous truncation may have succeeded before its flush failed.
            if self.blocks.sync().is_err() {
                return 0;
            }
            self.rewind_failed = false;
        }
        let mut undone = 0u64;
        loop {
            let at = self.blocks.live().header();
            if chain.hash_at(at.height) == Some(hash_bytes(at)) {
                break;
            }
            let before = at.height;
            match self.blocks.back() {
                Ok(true) => undone = undone.saturating_add(1),
                Ok(false) => break,
                Err(_) => {
                    undone = undone.saturating_add(before.saturating_sub(self.header().height));
                    self.rewind_failed = true;
                    break;
                }
            }
        }
        if undone > 0 {
            self.sum_error = None;
            self.sum_retry_at = None;
            self.failed_extension = None;
            // what waited was for the branch that is gone
            self.queue.discard_except(chain, self.blocks.live().header().height);
        }
        undone
    }

    /// Schedule downloads for the connected peers.
    pub fn plan(&mut self, now: Instant, chain: &HeaderChain, peers: &[SocketAddr]) -> Vec<(SocketAddr, u64, [u8; 32])> {
        if self.maturity_failure().is_some() {
            return Vec::new();
        }
        self.queue.plan(now, chain, peers, self.blocks.live().header().height, window(peers.len()))
    }

    /// Release requests that have timed out, returning sources that repeatedly stayed silent.
    pub fn expire(&mut self, now: Instant) -> Vec<SocketAddr> {
        if self.maturity_failure().is_some() {
            return Vec::new();
        }
        self.queue.expire(now)
    }

    /// Redistribute unanswered requests from a disconnected peer.
    pub fn forget(&mut self, addr: SocketAddr) {
        self.queue.forget(addr);
    }

    /// Requests for bodies of blocks that are out now, to all peers.
    pub(crate) fn in_flight(&self) -> usize {
        self.queue.in_flight()
    }

    /// A single arrival processed to completion, used by synchronous callers.
    pub fn arrived(&mut self, from: SocketAddr, block: Block, chain: &HeaderChain) -> Got {
        if let Some(height) = self.maturity_failure() {
            return Got::MaturityUnknown(height);
        }
        let height = block.header.height;
        let accepted = self.queue.receive(from, block, chain, self.blocks.live().header().height);
        if accepted != Got::Taken {
            return accepted;
        }
        if let Some((source, bad_height, why)) = self.queue.wait_for(height, chain) {
            self.refused = Some((bad_height, why));
            return Got::Invalid(source);
        }
        self.apply_ready(chain)
    }

    pub(crate) fn apply_ready(&mut self, chain: &HeaderChain) -> Got {
        self.apply_ready_at(Instant::now(), chain)
    }

    fn apply_ready_at(&mut self, now: Instant, chain: &HeaderChain) -> Got {
        if let Some(height) = self.maturity_failure() {
            return Got::MaturityUnknown(height);
        }
        if self.rewind_failed || self.extension_blocked(chain) {
            return Got::Taken;
        }
        if self.read_retry_at.is_some_and(|next| now < next) {
            return Got::Taken;
        }
        self.read_retry_at = None;
        let began = Instant::now();
        loop {
            // thousands may be ready at once: the nodes are not left unheard for so long
            if began.elapsed() >= APPLY_FOR {
                self.queue.again();
                break;
            }
            let at = self.blocks.live().header().height;
            let body = match self.queue.next(at, |height| chain.header_at(height)) {
                Ok(Some(body)) => body,
                Ok(None) => {
                    // A reorg can supersede the retained head during a storage fault.
                    self.queue.set_write_stalled(false, now);
                    break;
                }
                Err(_) => {
                    self.read_retry_at = now.checked_add(crate::state::STORAGE_RETRY);
                    break;
                }
            };
            let height = body.header.height;
            match self.blocks.add_received(&body.bytes, body.receipt, &body.header, body.maturity) {
                Ok(_) => {
                    self.failed_extension = None;
                    self.queue.applied(height);
                    self.queue.set_write_stalled(false, now);
                }
                Err(AddError::Rejected(Rejected::NotNext) | AddError::StagingCorrupt) => {
                    self.queue.finish(height);
                    self.queue.set_write_stalled(false, now);
                    break;
                }
                Err(AddError::Rejected(why)) => {
                    self.queue.set_write_stalled(false, now);
                    self.refused = Some((height, why));
                    if why == Rejected::Sums {
                        // The peer cannot repair an inconsistent local aggregate.
                        self.failed_extension = Some((Box::new(body.header), self.live().sum_basis().cloned()));
                        return Got::Taken;
                    }
                    if why == Rejected::MaturityUnknown {
                        self.queue.finish(height);
                        return Got::MaturityUnknown(height);
                    }
                    self.queue.rejected(height);
                    return Got::Invalid(body.from);
                }
                Err(AddError::Io(_)) => {
                    self.queue.set_write_stalled(true, now);
                    self.read_retry_at = now.checked_add(crate::state::STORAGE_RETRY);
                    break;
                }
            }
        }
        Got::Taken
    }

    fn maturity_failure(&self) -> Option<u64> {
        match self.refused {
            Some((height, Rejected::MaturityUnknown)) => Some(height),
            _ => None,
        }
    }

    /// Take over from `other`, which follows the same verified chain from
    /// an older archive header, the blocks that lead from this state to
    /// its own; see [`Blocks::carry_from`]. True once both are at one header.
    pub(crate) fn carry_from(&mut self, other: &mut Follow, chain: &HeaderChain, limit: usize) -> Result<bool, AddError> {
        self.blocks.carry_from(&mut other.blocks, limit, |height| chain.header_at(height))
    }

    /// Make sure what was written is on disk.
    pub fn sync(&mut self) {
        self.sync_failed = self.blocks.sync().is_err();
    }

    /// What comes after the wallet's position `at`. `at_tip` says whether
    /// the state stands at the tip of the header chain and no node claims
    /// more.
    pub fn step(&mut self, at: Option<Tip>, chain: &HeaderChain, at_tip: bool) -> Result<Step, Unknown> {
        self.step_with_recovery(at, chain, at_tip, None)
    }

    pub(crate) fn step_with_recovery(&mut self, at: Option<Tip>, chain: &HeaderChain, at_tip: bool, recovery: Option<CursorRecovery>) -> Result<Step, Unknown> {
        if !self.on_chain(chain) {
            return Err(Unknown);
        }
        let base = self.blocks.base();
        let anchor = self.archive_tip();
        let Some(at) = at else {
            return Ok(Step::Reanchor(anchor));
        };
        let ours = self.header().height;
        if at.height < anchor.height {
            return Ok(match chain.hash_at(at.height) {
                Some(hash) if hash == at.hash => Step::ReanchorExtending(anchor),
                Some(_) => Step::ReanchorForked(anchor),
                // the chain begins above it, as it does in a newer program
                None => Step::Reanchor(anchor),
            });
        }
        if at.height > ours {
            // Only a verified switch away from an exact former cursor can
            // move a wallet above the current applied height backwards.
            if at_tip {
                if let Some(recovery) = recovery.filter(|saved| saved.matches(at, chain)) {
                    return Ok(match recovery {
                        CursorRecovery::Shared { ancestor, .. } if ancestor.height >= anchor.height => {
                            Step::Rollback { to: ancestor.height }
                        }
                        _ => Step::ReanchorForked(anchor),
                    });
                }
            }
            return Err(Unknown);
        }
        // Rotation can pass an idle wallet while the applied state stays
        // on the verified branch. Its saved bodies are still that state's
        // verified ancestry. Don't interpret a compacted header as a fork.
        let compacted = if at.height >= chain.start().height() {
            None
        } else if at.height == anchor.height {
            Some(base.clone())
        } else {
            Some(self.blocks.read(at.height).map_err(|_| Unknown)?.ok_or(Unknown)?.header)
        };
        if compacted.as_ref().map(hash_bytes).or_else(|| chain.hash_at(at.height)) != Some(at.hash) {
            return Ok(match at.height.checked_sub(1) {
                Some(to) if at.height > anchor.height => Step::Rollback { to },
                _ => Step::ReanchorForked(anchor),
            });
        }
        if at.height == ours {
            // nothing new only at the tip; short of it, more is on the way
            return if at_tip { Ok(Step::Nothing) } else { Err(Unknown) };
        }
        let height = at.height.saturating_add(1);
        let before = compacted.or_else(|| verified(chain, at.height)).ok_or(Unknown)?;
        let block = self.blocks.read(height).ok().flatten().ok_or(Unknown)?;
        facts(&block, &before).map(|facts| Step::Block(Box::new(facts))).ok_or(Unknown)
    }
}

/// Evidence that an exact cursor on the old branch is no longer canonical.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CursorRecovery {
    DisplacedArchive { cursor: Tip, archive: Tip },
    Shared { cursor: Tip, ancestor: Tip, former_next: [u8; 32] },
}

impl CursorRecovery {
    pub(crate) fn matches(self, at: Tip, chain: &HeaderChain) -> bool {
        match self {
            Self::DisplacedArchive { cursor, archive } => cursor == at && at.height >= archive.height
                && chain.hash_at(archive.height).is_some_and(|hash| hash != archive.hash),
            Self::Shared { cursor, ancestor, former_next } => cursor == at && at.height > ancestor.height
                && chain.hash_at(ancestor.height) == Some(ancestor.hash)
                && ancestor.height.checked_add(1).and_then(|next| chain.hash_at(next))
                    .is_some_and(|hash| hash != former_next),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn only_a_progressing_sum_batch_requests_one_immediate_turn() -> Result<(), String> {
        use fly_chain_headers::{testkit::TestChain, Net};
        use fly_chain_state::advance::Maturity;
        use fly_chain_state::testkit::{Source, Temp};

        let source = Source::thin(40);
        let dir = Temp::new("sum-next-turn");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        let journal = Temp::new("sum-next-turn-journal");
        follow.blocks = Blocks::open_checking(
            &journal.0, || Ok(source.collect()), false, |h| chain.header_at(h), Some(1),
        ).map_err(|e| format!("{e:?}"))?.0;
        for h in 21..=24 {
            let b = source.blocks.get(h).ok_or("block")?;
            let maturity = Maturity::at(b.header.height, |h| verified(&chain, h));
            follow.blocks.add(b, &b.header, maturity).map_err(|e| format!("{e:?}"))?;
        }
        let b = source.blocks.get(24).ok_or("basis")?;
        let k = b.kernels().first().ok_or("kernel")?.excess;
        let basis = Basis::new(&b.header, k, &b.header, k).map_err(|e| format!("{e:?}"))?;
        let start = Instant::now();
        while follow.blocks.sum_replay_height().is_none() {
            assert!(!follow.check_sum_batch(&basis, 1));
            assert!(start.elapsed().as_secs() < 30);
            if follow.blocks.sum_replay_height().is_none() {
                assert!(!follow.take_sum_continuation());
                std::thread::yield_now();
            }
        }
        assert_eq!(follow.blocks.sum_replay_height(), Some(21));
        assert!(follow.take_sum_continuation());
        assert!(!follow.take_sum_continuation());
        assert!(!follow.check_sum_batch(&basis, 0));
        assert!(!follow.take_sum_continuation());
        assert!(!follow.check_sum_batch(&basis, 2));
        assert!(follow.take_sum_continuation());
        // This synthetic basis deliberately fails at its anchor.
        assert!(!follow.check_sum_batch(&basis, 1));
        assert!(follow.sum_failure().is_some());
        assert!(!follow.take_sum_continuation());
        Ok(())
    }

    #[test]
    fn sum_fault_on_next_body_survives_prefix_checks_and_releases_on_new_basis() -> Result<(), String> {
        use fly_chain_headers::{testkit::TestChain, Net};
        use fly_chain_state::testkit::{Source, Temp};

        let source = Source::thin(40);
        let dir = Temp::new("sum-extension");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        let dir2 = Temp::new("sum-extension-journal");
        follow.blocks = Blocks::open_checking(
            &dir2.0, || Ok(source.collect()), false, |h| chain.header_at(h), Some(1),
        ).map_err(|e| format!("{e:?}"))?.0;
        let basis_at = |h: usize| -> Result<Basis, String> {
            let b = source.blocks.get(h).ok_or("basis")?;
            let k = b.kernels().first().ok_or("kernel")?.excess;
            Basis::new(&b.header, k, &b.header, k).map_err(|e| format!("{e:?}"))
        };
        // H=21 deliberately triggers a real global-sum rejection because
        // the test chain cannot be attested by a Mainnet basis.
        let basis = basis_at(21)?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let now = Instant::now();
        while follow.live().sum_basis().is_none() {
            assert!(!follow.check_sums(&basis));
            assert_eq!(follow.sum_failure(), None);
            assert!(now.elapsed().as_secs() < 30);
            std::thread::yield_now();
        }
        assert_eq!(follow.plan(now, &chain, &[peer]).first().map(|a| a.1), Some(21));
        let body = source.blocks.get(21).ok_or("body")?;
        assert_eq!(follow.arrived(peer, body.clone(), &chain), Got::Taken);
        for _ in 0..3 {
            assert!(!follow.check_sums(&basis));
            assert_eq!(follow.sum_failure(), Some(Failure::Mismatch));
            assert!(!follow.take_sum_continuation());
            assert_eq!(follow.failed_sum_header(), Some(&body.header));
            assert!(follow.extension_blocked(&chain));
            assert!(!follow.body_read_pending());
        }
        // A new basis may retry the retained block, without losing the fault
        // until this exact extension has actually been accepted.
        assert!(!follow.check_sums(&basis_at(22)?));
        assert_eq!(follow.sum_failure(), Some(Failure::Mismatch));
        assert_eq!(follow.apply_ready(&chain), Got::Taken);
        assert_eq!(follow.header(), &body.header);
        assert_eq!(follow.sum_failure(), None);
        assert!(follow.live().tally().is_none());
        Ok(())
    }

    #[test]
    fn failed_final_body_write_recovers_without_peers_and_survives_reopen() -> Result<(), String> {
        use fly_chain_headers::{testkit::TestChain, Net};
        use fly_chain_state::testkit::{Source, Temp};
        use std::fs::File;

        let source = Source::thin(40);
        let dir = Temp::new("final-body-write-retry");
        let headers = source.headers();
        let record = TestChain::from_headers(headers.clone()).record(14);
        let (mut chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        chain.offer(headers.get(15..).ok_or("headers")?, 2_000_000_000).map_err(|e| format!("{e:?}"))?;
        let open = || Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"));
        let mut follow = open()?;
        let peer = SocketAddr::from(([127, 0, 0, 1], 1000));
        let now = Instant::now();
        assert_eq!(follow.plan(now, &chain, &[peer]).first().map(|a| a.1), Some(21));
        for n in 1..=3 {
            assert_eq!(follow.plan(now + crate::schedule::ASK_GAP * n, &chain, &[peer]).first().map(|a| a.1), Some(21 + u64::from(n)));
        }
        let read_only_path = dir.0.join("read-only-descriptor");
        File::create(&read_only_path).map_err(|e| e.to_string())?;
        let read_only = File::open(&read_only_path).map_err(|e| e.to_string())?;
        let writable = follow.blocks.swap_file_for_test(read_only);
        let start = follow.file_len();
        assert_eq!(follow.arrived(peer, source.blocks.get(21).ok_or("body")?.clone(), &chain), Got::Taken);
        assert_eq!((follow.header().height, follow.file_len()), (20, start));
        assert!(follow.file_trouble());
        assert!(!follow.body_read_pending(), "report the failed write, not a header read");
        let retry = follow.read_retry_at.ok_or("missing retry")? + crate::schedule::SEGMENT_TIMEOUT;
        assert!(follow.expire(retry).is_empty());
        assert_eq!(follow.queue.outstanding(peer), 3);
        assert!(follow.plan(retry, &chain, &[peer]).is_empty());
        follow.forget(peer);
        drop(follow.blocks.swap_file_for_test(writable));
        follow.sync();
        assert!(follow.file_trouble(), "an idle flush must not clear a failed append");
        assert_eq!(follow.apply_ready_at(retry, &chain), Got::Taken);
        assert_eq!(follow.header().height, 21);
        follow.sync();
        assert!(!follow.file_trouble());
        drop(follow);
        let reopened = open()?;
        assert_eq!(reopened.reopened(), Reopened { kept: 1, cut_bytes: 0 });
        assert_eq!(reopened.header(), headers.get(21).ok_or("header")?);
        Ok(())
    }

    #[test]
    fn a_wallet_above_the_followed_height_reanchors_only_on_a_displaced_archive() -> Result<(), String> {
        use fly_chain_headers::{testkit::TestChain, Net};
        use fly_chain_state::testkit::{Source, Temp};

        let mut source = Source::thin(40);
        let old = source.archive();
        let displaced = Tip { height: old.height, hash: hash_bytes(&old) };
        let old_head = &source.blocks.last().ok_or("old head")?.header;
        let wallet = Tip { height: old_head.height, hash: hash_bytes(old_head) };
        source.branch(18, 26);
        let anchor = source.archive();
        let current = Tip { height: anchor.height, hash: hash_bytes(&anchor) };
        assert_eq!(displaced.height, current.height);
        assert_ne!(displaced.hash, current.hash);

        // Isolate the feed's decision when the applied and verified head is
        // below the previous wallet cursor. Fork choice is checked elsewhere.
        let dir = Temp::new("wallet-ahead-of-replaced-archive");
        let record = TestChain::from_headers(source.headers()).record(anchor.height);
        let (chain, _) = HeaderChain::open(&dir.0, Net::Automated, &record).map_err(|e| format!("{e:?}"))?;
        let mut follow = Follow::open(&dir.0, source.collect(), &chain).map_err(|e| format!("{e:?}"))?;
        assert_eq!(follow.step(Some(wallet), &chain, true), Err(Unknown));
        let archive = |cursor, archive| Some(CursorRecovery::DisplacedArchive { cursor, archive });
        assert_eq!(follow.step_with_recovery(Some(wallet), &chain, true, archive(wallet, current)), Err(Unknown));
        assert_eq!(follow.step_with_recovery(Some(wallet), &chain, true, archive(current, displaced)), Err(Unknown));
        assert_eq!(follow.step_with_recovery(Some(wallet), &chain, false, archive(wallet, displaced)), Err(Unknown));
        assert_eq!(follow.step_with_recovery(Some(wallet), &chain, true, archive(wallet, displaced)), Ok(Step::ReanchorForked(current)));
        Ok(())
    }

    /// Blocks are asked for a window ahead of the state, never past the
    /// tip of the header chain, and not those that already wait.
    #[test]
    fn blocks_are_asked_for_a_window_ahead() {
        let none = |_| false;
        assert_eq!((window(1),window(8),window(40)),(4,32,128));
        assert_eq!(ask_ahead(100, 1000, WINDOW, none), (101..101 + WINDOW).collect::<Vec<u64>>());
        assert_eq!(ask_ahead(995, 1000, WINDOW, none), (996..=1000).collect::<Vec<u64>>(), "not past the tip");
        assert_eq!(ask_ahead(1000, 1000, WINDOW, none), Vec::<u64>::new());
        assert_eq!(ask_ahead(1005, 1000, WINDOW, none), Vec::<u64>::new(), "the header chain is shorter for a moment");
        let waiting = |height: u64| height == 102 || height == 103;
        assert_eq!(ask_ahead(100, 1000, WINDOW, waiting), (101..103 + WINDOW).filter(|h| *h != 102 && *h != 103).collect::<Vec<u64>>());
        // what waits takes no place from what is asked for, as far as the limit
        assert_eq!(ask_ahead(100, 9000, 4, |height| height <= 3000), vec![3001, 3002, 3003, 3004]);
        assert_eq!(ask_ahead(100, 9000, 4, |height| height < 100 + AHEAD), vec![100 + AHEAD]);
        assert!(ask_ahead(100, 9000, 4, |height| height <= 100 + AHEAD).is_empty());
    }

    /// The block whose turn it is goes to a second peer when the first has
    /// kept it for a moment; no other block does, and not before.
    #[test]
    fn the_block_whose_turn_it_is_is_asked_twice() {
        let (a, b): (SocketAddr, SocketAddr) = ("127.0.0.1:1".parse().unwrap(), "127.0.0.1:2".parse().unwrap());
        let hedge_after = std::time::Duration::from_secs(1);
        let mut schedule = Schedule::new();
        let t0 = Instant::now();
        let first = asks(&mut schedule, t0, 100, 1000, |_| false, &[a], window(1));
        assert_eq!(first, vec![(a, 101)], "one at a time to one node");
        // b comes; before the moment is up it gets what is next in the
        // window, and 101 stays with a alone
        let soon = t0 + hedge_after / 2;
        let then = asks(&mut schedule, soon, 100, 1000, |_| false, &[a, b], window(2));
        assert!(then.contains(&(b, 102)) && !then.iter().any(|(_, height)| *height == 101), "{then:?}");
        // once it is up, b is asked for 101 too - and only for that
        let later = t0 + hedge_after + crate::schedule::ASK_GAP;
        let now = asks(&mut schedule, later, 100, 1000, |_| false, &[a, b], window(2));
        assert!(now.contains(&(b, 101)), "{now:?}");
        assert_eq!(now.iter().filter(|(_, height)| *height == 101).count(), 1, "{now:?}");
        // and never a third time
        let much_later = later + hedge_after * 10;
        assert!(!asks(&mut schedule, much_later, 100, 1000, |_| false, &[a, b], window(2)).iter().any(|(_, height)| *height == 101));
        // at the tip there is nothing whose turn it is
        let mut schedule = Schedule::new();
        assert!(asks(&mut schedule, t0, 1000, 1000, |_| false, &[a, b], window(2)).is_empty());
    }
}
