//! Raw mainnet commitments. Only this module produces a checked global sum.
//! No deserializer, cached attestation or wallet data enters this calculation.
use grin_core::{
    consensus::REWARD,
    core::{committed::Committed, hash::Hashed, pmmr, Block, BlockHeader, CommitWrapper},
    global::{self, ChainTypes},
};
use grin_util::secp::{pedersen::Commitment, ContextFlag, Secp256k1};
use std::{sync::Arc, thread};

/// Failure of the local witness. An absent block is not evidence of a bad peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Failure {
    /// Wrong chain, source generation or nonconsecutive headers.
    Branch,
    /// Impossible count or arithmetic overflow.
    Size,
    /// Invalid point or unrepresentable aggregate.
    Point,
    /// The stock Grin equation did not hold.
    Mismatch,
    /// Cannot re-read an authenticated journal record.
    Storage,
}

thread_local! {
 static SECP: Secp256k1=Secp256k1::with_caps(ContextFlag::Commit);
}

fn sum(plus: Vec<Commitment>, minus: Vec<Commitment>) -> Result<Commitment, Failure> {
    if plus.is_empty() {
        return Err(Failure::Point);
    }
    SECP.with(|s| s.commit_sum(plus, minus))
        .map_err(|_| Failure::Point)
}

// secp materializes every input point. Bound its working set, including
// the single-worker Android case. Infinity within a batch is not proof
// that the full sum is invalid, so a failed batch always retries in full.
fn batched(items: &[Commitment]) -> Result<Commitment, Failure> {
    const BATCH: usize = 4096;
    if items.len() <= BATCH {
        return sum(items.to_vec(), Vec::new());
    }
    let parts = items.chunks(BATCH)
        .map(|batch| sum(batch.to_vec(), Vec::new()))
        .collect::<Result<Vec<_>, _>>()?;
    sum(parts, Vec::new())
}

/// Sum every output, sharing a single input slice between workers.
pub fn sum_outputs(items: &[Commitment], workers: usize) -> Result<Commitment, Failure> {
    let count = workers.clamp(1, 4).min(items.len());
    if count > 1 {
        let partial = thread::scope(|scope| {
            let mut jobs = Vec::new();
            for chunk in items.chunks(items.len().div_ceil(count)) {
                jobs.push(
                    thread::Builder::new()
                        .spawn_scoped(scope, move || batched(chunk)),
                );
            }
            let mut ok = true;
            let mut points = Vec::new();
            for job in jobs {
                match job.ok().and_then(|j| j.join().ok()).and_then(Result::ok) {
                    Some(p) => points.push(p),
                    None => ok = false,
                }
            }
            ok.then_some(points)
        });
        // A valid input can contain a cancelling subset. Never discard that subset.
        if let Some(result) = partial.and_then(|parts| sum(parts, Vec::new()).ok()) {
            return Ok(result);
        }
    } else if items.len() <= 4096 {
        return sum(items.to_vec(), Vec::new());
    } else if let Ok(total) = batched(items) {
        return Ok(total);
    }
    sum(items.to_vec(), Vec::new())
}

/// Append excesses to a nonempty, raw kernel sum, with no fee or offset.
pub fn extend_kernel(previous: Commitment, excesses: &[Commitment]) -> Result<Commitment, Failure> {
    if excesses.is_empty() {
        return Err(Failure::Size);
    }
    let mut all = vec![previous];
    all.extend_from_slice(excesses);
    sum(all, Vec::new())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Totals {
    u: Commitment,
    k: Commitment,
}
impl Committed for Totals {
    fn inputs_committed(&self) -> Vec<Commitment> {
        vec![]
    }
    fn outputs_committed(&self) -> Vec<Commitment> {
        vec![self.u]
    }
    fn kernels_committed(&self) -> Vec<Commitment> {
        vec![self.k]
    }
}

fn kernels(h: &BlockHeader) -> Result<u64, Failure> {
    if h.kernel_mmr_size == 0
        || h.kernel_mmr_size > crate::mmr::MAX_SIZE
        || pmmr::peak_map_height(h.kernel_mmr_size).1 != 0
    {
        return Err(Failure::Size);
    }
    Ok(pmmr::n_leaves(h.kernel_mmr_size))
}

fn overage(h: &BlockHeader) -> Result<i64, Failure> {
    if global::get_chain_type() != ChainTypes::Mainnet {
        return Err(Failure::Branch);
    }
    // genesis_main has a reward. Determine that once, as txhashset does.
    static REWARD_AT_ZERO: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let genesis = *REWARD_AT_ZERO
        .get_or_init(|| grin_core::genesis::genesis_main().header.kernel_mmr_size > 0);
    h.height
        .checked_add(u64::from(genesis))
        .and_then(|n| n.checked_mul(REWARD))
        .and_then(|n| i64::try_from(n).ok())
        .ok_or(Failure::Size)?;
    Ok(h.total_overage(genesis))
}

/// Verified by the caller against M3/M5 and, when needed, the gap PMMR.
/// This is a kernel input, never a verified UTXO sum.
#[derive(Clone, Debug, PartialEq)]
pub struct Basis(Arc<Source>);
#[derive(Debug, PartialEq)]
struct Source {
    origin: BlockHeader,
    original: Commitment,
    first: BlockHeader,
    k: Commitment,
}
impl Basis {
    /// Use the M5 excess at H, or its exact extension at A if A > H.
    pub fn new(
        origin: &BlockHeader,
        original: Commitment,
        first: &BlockHeader,
        k: Commitment,
    ) -> Result<Self, Failure> {
        if first.height < origin.height
            || (first.height == origin.height && (first != origin || k != original))
            || kernels(first)?
                .checked_sub(kernels(origin)?)
                .ok_or(Failure::Size)?
                < first.height.saturating_sub(origin.height)
        {
            return Err(Failure::Branch);
        }
        Ok(Self(Arc::new(Source {
            origin: origin.clone(),
            original,
            first: first.clone(),
            k,
        })))
    }
    /// First common boundary of both sums.
    pub fn first(&self) -> &BlockHeader {
        &self.0.first
    }
}

/// A prefix that has passed Grin's exact global equation at its last header.
#[derive(Debug, Clone, PartialEq)]
pub struct Verified {
    basis: Basis,
    header: BlockHeader,
    totals: Totals,
    count: u64,
}
impl Verified {
    fn check(basis: Basis, header: &BlockHeader, totals: Totals) -> Result<Self, Failure> {
        let count = kernels(header)?;
        // The first return value includes the emission adjustment; never carry it.
        totals
            .verify_kernel_sums(overage(header)?, header.total_kernel_offset())
            .map_err(|_| Failure::Mismatch)?;
        Ok(Self {
            basis,
            header: header.clone(),
            totals,
            count,
        })
    }
    /// Complete header (the PoW hash alone does not bind a deserialized header).
    pub fn header(&self) -> &BlockHeader {
        &self.header
    }
    /// Height of the source M5 and the first matched header are distinct.
    pub fn basis(&self) -> &Basis {
        &self.basis
    }
    /// Number of included kernel leaves.
    pub fn kernels(&self) -> u64 {
        self.count
    }
    /// Unadjusted outputs and excesses, for comparison with an independent pass.
    pub fn raw(&self) -> (Commitment, Commitment) {
        (self.totals.u, self.totals.k)
    }
    pub(crate) fn next(&self, block: &Block) -> Result<Self, Failure> {
        let h = &block.header;
        consecutive(&self.header, block)?;
        let u = shift(self.totals.u, block)?;
        let k = extend_kernel(
            self.totals.k,
            &block.kernels().iter().map(|k| k.excess).collect::<Vec<_>>(),
        )?;
        Self::check(self.basis.clone(), h, Totals { u, k })
    }
}

fn consecutive(prev: &BlockHeader, block: &Block) -> Result<(), Failure> {
    let h = &block.header;
    if prev.height.checked_add(1) != Some(h.height) || h.prev_hash != prev.hash() {
        return Err(Failure::Branch);
    }
    if kernels(prev)?.checked_add(u64::try_from(block.kernels().len()).map_err(|_| Failure::Size)?)
        != Some(kernels(h)?)
        || block.kernels().is_empty()
    {
        return Err(Failure::Size);
    }
    Ok(())
}

fn shift(raw: Commitment, block: &Block) -> Result<Commitment, Failure> {
    // All these inputs were matched to the actual UTXO set by Live::apply.
    let inputs: Vec<CommitWrapper> = block.inputs().into();
    let spent = inputs.iter().map(|i| i.commitment()).collect();
    let mut created = vec![raw];
    created.extend(block.outputs().iter().map(|o| o.commitment()));
    sum(created, spent)
}

/// Private prefix prior to B, or an unbroken sequence of successful checks.
#[derive(Clone)]
pub(crate) enum Cursor {
    Bridging(Basis, BlockHeader, Commitment),
    Checked(Verified),
}
impl Cursor {
    pub(crate) fn begin(basis: Basis, a: &BlockHeader, u: Commitment) -> Result<Self, Failure> {
        let h = basis.first();
        if a.height < basis.0.origin.height && *h == basis.0.origin {
            return Ok(Self::Bridging(basis, a.clone(), u));
        }
        if h != a {
            return Err(Failure::Branch);
        }
        let k = basis.0.k;
        Verified::check(basis, a, Totals { u, k }).map(Self::Checked)
    }
    pub(crate) fn next(&self, block: &Block) -> Result<Self, Failure> {
        match self {
            Self::Checked(t) => t.next(block).map(Self::Checked),
            Self::Bridging(basis, previous, u) => {
                consecutive(previous, block)?;
                Self::begin(basis.clone(), &block.header, shift(*u, block)?)
            }
        }
    }
    pub(crate) fn at(&self) -> (&Basis, &BlockHeader) {
        match self {
            Self::Checked(t) => (&t.basis, &t.header),
            Self::Bridging(b, h, _) => (b, h),
        }
    }
    // Never promote a Bridging cursor to Verified. Use its UTXO sum only
    // for an extra comparison against the already authenticated M5 boundary.
    #[cfg(feature = "gs11")]
    pub(crate) fn before_origin(
        &self,
        origin: &Verified,
        excesses: Vec<Commitment>,
    ) -> Option<(Commitment, Commitment)> {
        let Self::Bridging(basis, at, u) = self else { return None };
        if basis != origin.basis() || &basis.0.origin != origin.header()
            || basis.0.original != origin.raw().1 || at.height >= origin.header().height
            || kernels(at).ok()?.checked_add(u64::try_from(excesses.len()).ok()?)? != origin.count
        {
            return None;
        }
        let k = sum(vec![origin.raw().1], excesses).ok()?;
        compare_raw(at, *u, k).ok()?;
        Some((*u, k))
    }

    pub(crate) fn checked(&self) -> Option<&Verified> {
        if let Self::Checked(t) = self {
            Some(t)
        } else {
            None
        }
    }
}

/// Isolated arithmetic test at an already validated state boundary. Does not
/// issue a Verified receipt or insert anything into the block journal.
pub fn compare_raw(h: &BlockHeader, u: Commitment, k: Commitment) -> Result<(), Failure> {
    Totals { u, k }
        .verify_kernel_sums(overage(h)?, h.total_kernel_offset())
        .map_err(|_| Failure::Mismatch)?;
    Ok(())
}
