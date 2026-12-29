//! What the node takes from a point: all kernels and outputs up to its block.
use base_point::BasePoint;
use grin_core::core::{hash::Hash, BlockHeader};
use grin_rangeproof_verify::Continuation;
use grin_util::secp::{key::PublicKey, pedersen::Commitment, ContextFlag, Secp256k1};
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::node) struct Boundary(Arc<Parts>);

struct Parts {
    point: BasePoint,
    peaks: Vec<Hash>,
    excess: Commitment,
    outputs: Arc<Continuation>,
}

impl Boundary {
    /// `None` if the sum is not one canonical point of the curve.
    pub(super) fn new(point: BasePoint) -> Option<Self> {
        let sum = point.kernels().sum();
        let secp = Secp256k1::with_caps(ContextFlag::Commit);
        let key = PublicKey::from_slice(&secp, &sum).ok()?;
        if key.serialize_vec(&secp, true).as_slice() != sum {
            return None;
        }
        let excess = Commitment::from_pubkey(&secp, &key).ok()?;
        let peaks = point.kernels().peaks().iter().map(|peak| Hash::from_vec(peak)).collect();
        let outputs = Arc::new(point.outputs().clone());
        Some(Self(Arc::new(Parts { point, peaks, excess, outputs })))
    }

    /// Real Mainnet parts of block 4,149,868 without a proof.
    #[cfg(test)]
    pub(in crate::node) fn unproved() -> Self {
        use base_point::testkit::{open_unproved, unproved_file};
        Self::new(open_unproved(&unproved_file(0)).expect("the parts agree")).expect("a sum")
    }

    pub(super) fn point(&self) -> &BasePoint {
        &self.0.point
    }
    pub(in crate::node) fn header(&self) -> &BlockHeader {
        self.0.point.header()
    }
    pub(in crate::node) fn kernels(&self) -> u64 {
        self.0.point.kernels().count()
    }
    /// Peaks of the kernel MMR, left to right.
    pub(in crate::node) fn peaks(&self) -> &[Hash] {
        &self.0.peaks
    }
    /// Sum of all excesses up to this very block, never of a later one.
    pub(in crate::node) fn excess(&self) -> Commitment {
        self.0.excess
    }
    pub(in crate::node) fn outputs(&self) -> &Arc<Continuation> {
        &self.0.outputs
    }
    /// SHA-256 of the file.
    pub(in crate::node) fn digest(&self) -> [u8; 32] {
        self.0.point.digest()
    }
    /// The same point, not only an equal one.
    pub(in crate::node) fn is(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
