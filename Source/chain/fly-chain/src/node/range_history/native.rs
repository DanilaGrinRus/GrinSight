//! Bulletproofs of outputs, checked with Grin's own library.
use fly_paycore_chain_port::OutputFact;
use grin_util::secp::{
    constants::SINGLE_BULLET_PROOF_SIZE,
    pedersen::{Commitment, RangeProof},
    ContextFlag, Secp256k1,
};

const BATCH: usize = 64;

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
