//! Verify the live archive prefix independently of M6. Old authenticates
//! each segment under the served header and supplies the corresponding
//! live commitments. We additionally require *every* position from Live,
//! in order, and check the Bulletproofs with Grin's secp256k1 library.
use super::{selected, tip, Follow, HeaderChain, Net, Old, Tip};
use fly_chain_state::advance::Live;
use fly_paycore_chain_port::OutputFact;
use grin_core::core::{pmmr, OutputFeatures};
use grin_util::secp::{
    constants::SINGLE_BULLET_PROOF_SIZE,
    pedersen::{Commitment, RangeProof},
    ContextFlag, Secp256k1,
};
use std::{
    thread::{self, JoinHandle},
    time::Instant,
};

const PIECE: u64 = 1 << 11;
const BATCH: usize = 64;

pub(super) struct Scan {
    net: Net,
    archive: Tip,
    generation: u64,
    // Later spends may shrink a checked set. A rollback below any sampled
    // state may revive an unchecked UTXO, so invalidate the entire scan.
    sampled: Tip,
    leaves: u64,
    next: u64,
    worker: Option<JoinHandle<bool>>,
    failure: Option<&'static str>,
}

impl Scan {
    pub(super) fn start(chain: &HeaderChain, follow: &Follow) -> Option<Self> {
        let archive = follow.archive_tip();
        let header = chain.header_at(archive.height).ok()??;
        let leaves = header.output_mmr_count();
        if tip(&header) != archive
            || leaves == 0
            || leaves > u64::from(u32::MAX)
            || pmmr::insertion_to_pmmr_index(leaves) != header.output_mmr_size
        {
            return None;
        }
        Some(Self {
            net: chain.net(),
            generation: follow.generation(),
            archive,
            sampled: tip(follow.header()),
            leaves,
            next: 0,
            worker: None,
            failure: None,
        })
    }

    pub(super) fn compatible(&self, chain: &HeaderChain, follow: &Follow) -> bool {
        self.net == chain.net()
            && self.generation == follow.generation()
            && self.archive == follow.archive_tip()
            && selected(chain, self.archive)
            && self.sampled.height <= follow.header().height
            && selected(chain, self.sampled)
    }

    pub(super) fn complete(&self) -> bool {
        self.failure.is_none() && self.worker.is_none() && self.next == self.leaves.div_ceil(PIECE)
    }

    pub(super) fn reason(&self) -> &'static str {
        self.failure.unwrap_or(if self.worker.is_some() {
            "range_native_checking"
        } else {
            "range_native_segments"
        })
    }

    pub(super) fn tick(
        &mut self,
        chain: &HeaderChain,
        follow: &Follow,
        old: &mut Old,
        now: Instant,
    ) {
        if self.failure.is_some()
            || self.complete()
            || self.worker.as_ref().is_some_and(|w| !w.is_finished())
        {
            return;
        }
        if let Some(worker) = self.worker.take() {
            if !matches!(worker.join(), Ok(true)) {
                self.failure = Some("range_native_proof");
                return;
            }
            self.next = self.next.saturating_add(1);
        }
        // Skip empty pieces without involving the wallet, even at leaf 0.
        // Bound work per network tick on highly pruned trees.
        let live = follow.live();
        for _ in 0..32 {
            if self.complete() {
                break;
            }
            let first = self.next.saturating_mul(PIECE);
            let end = first.saturating_add(PIECE).min(self.leaves);
            let (Ok(lo), Ok(hi)) = (u32::try_from(first), u32::try_from(end)) else {
                self.failure = Some("range_native_size");
                return;
            };
            let expected = live.bitmap().range_cardinality(lo..hi);
            self.sampled = tip(follow.header());
            if expected == 0 {
                self.next = self.next.saturating_add(1);
                continue;
            }
            let Ok(piece) = old.ask(self.next, None, now, live) else {
                return;
            };
            if piece.before < self.archive.height {
                // A rotation may leave a piece cached at the previous
                // archive. It cannot prove newly added positions. Discard
                // it and let the normal scheduler ask at the new archive.
                old.taken_back();
                return;
            }
            if piece.bare
                || piece.at != self.sampled
                || piece.before > self.sampled.height
                || chain.hash_at(piece.before).is_none()
            {
                return;
            }
            let facts: Vec<_> = piece
                .outputs
                .into_iter()
                .take_while(|fact| fact.pos < pmmr::insertion_to_pmmr_index(end))
                .collect();
            if !matches_positions(&facts, live, first, end, expected) {
                self.failure = Some("range_native_positions");
                return;
            }
            self.worker = thread::Builder::new()
                .name("native-ranges".into())
                .spawn(move || verify(&facts))
                .ok();
            if self.worker.is_none() {
                self.failure = Some("range_native_worker");
            }
            return;
        }
    }
}

fn matches_positions(
    facts: &[OutputFact],
    live: &Live,
    first: u64,
    end: u64,
    expected: u64,
) -> bool {
    u64::try_from(facts.len()).ok() == Some(expected)
        && facts
            .windows(2)
            .all(|pair| matches!(pair,[a,b] if a.pos < b.pos))
        && facts.iter().all(|fact| {
            pmmr::pmmr_leaf_to_insertion_index(fact.pos).is_some_and(|leaf| {
                (first..end).contains(&leaf)
                    && u32::try_from(leaf).is_ok_and(|index| live.bitmap().contains(index))
                    && live.unspent(&fact.commit).is_some_and(|item| {
                        item.pos == fact.pos
                            && (item.features == OutputFeatures::Coinbase) == fact.coinbase
                    })
            })
        })
}

// Grin's batch verifier takes the size from the first proof. Enforce the
// canonical size on *each* element before entering the library.
pub(super) fn verify(facts: &[OutputFact]) -> bool {
    if facts.is_empty() {
        return false;
    }
    let secp = Secp256k1::with_caps(ContextFlag::Commit);
    for batch in facts.chunks(BATCH) {
        let mut commitments = Vec::with_capacity(batch.len());
        let mut proofs = Vec::with_capacity(batch.len());
        for fact in batch {
            if fact.proof.len() != SINGLE_BULLET_PROOF_SIZE {
                return false;
            }
            let mut proof = RangeProof::zero();
            let Some(bytes) = proof.proof.get_mut(..fact.proof.len()) else {
                return false;
            };
            bytes.copy_from_slice(&fact.proof);
            proof.plen = fact.proof.len();
            proofs.push(proof);
            commitments.push(Commitment(fact.commit));
        }
        if secp
            .verify_bullet_proof_multi(commitments, proofs, None)
            .is_err()
        {
            return false;
        }
    }
    true
}
