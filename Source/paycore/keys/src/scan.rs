//! Recognising the wallet's own outputs.
//!
//! Rewinding only yields a candidate amount and key path. The derived
//! commitment must match and the message and proof must both verify. Nothing here proves that the output is in the chain,
//! unspent or mature: that is the business of the verified state (Level 5).
use crate::ledger::BranchState;
use crate::path::{classify, KeyPath};
use grin_core::consensus::{
    HARD_FORK_INTERVAL, TESTING_HARD_FORK_INTERVAL, TESTNET_FIRST_HARD_FORK, WEEK_HEIGHT,
};
use grin_core::libtx::proof::{self, LegacyProofBuilder, ProofBuild, ProofBuilder};
use grin_keychain::{Identifier, Keychain, SwitchCommitmentType};
use grin_util::secp::pedersen::{Commitment, ProofMessage, RangeProof};

/// How a found output relates to this wallet instance. This is a statement
/// about the key path only. In particular [`Origin::CurrentBranch`] does not
/// make a record `fresh`: that also needs the local record written before the
/// output was disclosed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Path in the branch this instance is handing out from.
    CurrentBranch,
    /// Path in a branch this journal opened earlier (before a rollback or move).
    EarlierBranch,
    /// Path in a branch this journal never opened: another device, or an
    /// installation before a restore.
    ForeignBranch,
    /// Received without state (grin-wallet issue 844); no deal record exists.
    Stateless,
    /// Sequential key of grin-wallet or of v0.1.
    Legacy,
}

/// An output of this wallet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Amount committed to.
    pub amount: u64,
    /// Identifier recovered from the proof.
    pub key_id: Identifier,
    /// The path, if it is of a known class.
    pub path: Option<KeyPath>,
}

/// Rewinding failed for a reason other than "not ours".
#[derive(Debug, PartialEq, Eq)]
pub struct ScanError;

/// Try to rewind `proof` with the wallet seed. `Ok(None)` means neither
/// enabled format produced a matching commitment. An unsupported message
/// for a matching commitment leaves the search incomplete.
pub fn rewind<K: Keychain>(
    keychain: &K,
    commit: Commitment,
    proof: RangeProof,
) -> Result<Option<Found>, ScanError> {
    OutputRewinder::new(keychain, None).rewind(commit, proof)
}

#[derive(Clone, Copy)]
enum Format {
    Modern,
    Legacy,
}

/// Reuse key derivation while scanning outputs from one block or archive piece.
pub struct OutputRewinder<'a, K: Keychain> {
    keychain: &'a K,
    modern: ProofBuilder<'a, K>,
    legacy: Option<LegacyProofBuilder<'a, K>>,
    legacy_first: bool,
}

impl<'a, K: Keychain> OutputRewinder<'a, K> {
    /// Use the upstream legacy window for a known (journal network, creation height). An archival
    /// output may predate its anchor by years; without a birth height, try both.
    pub fn new(keychain: &'a K, birth: Option<(u8, u64)>) -> Self {
        // Network tags come from the wallet journal identity (host Network::tag).
        // An independent wallet worker need not have Grin thread-local state.
        let early = birth.and_then(|(network, height)| {
            let fork = match network {
                1 => HARD_FORK_INTERVAL,
                2 => TESTNET_FIRST_HARD_FORK,
                3 => TESTING_HARD_FORK_INTERVAL,
                _ => return None,
            };
            Some(height.saturating_sub(2 * WEEK_HEIGHT) < fork)
        });
        let legacy_first = early == Some(true);
        Self {
            keychain,
            modern: ProofBuilder::new(keychain),
            legacy: (early != Some(false)).then(|| LegacyProofBuilder::new(keychain)),
            legacy_first,
        }
    }

    /// A successful rewind still requires the path and amount to open this commitment.
    pub fn rewind(
        &self,
        commit: Commitment,
        proof: RangeProof,
    ) -> Result<Option<Found>, ScanError> {
        if proof.plen != grin_util::secp::constants::SINGLE_BULLET_PROOF_SIZE {
            return Err(ScanError);
        }
        let modern = || self.try_builder(&self.modern, commit, proof, Format::Modern);
        let legacy = || match &self.legacy {
            Some(builder) => self.try_builder(builder, commit, proof, Format::Legacy),
            None => Ok(None),
        };
        if self.legacy_first {
            match legacy()? {
                Some(v) => Ok(Some(v)),
                None => modern(),
            }
        } else {
            match modern()? {
                Some(v) => Ok(Some(v)),
                None => legacy(),
            }
        }
    }

    // Grin's convenience rewind returns None both on a nonce miss and
    // when check_output rejects an opened message. Keep the distinction
    // without replacing its format-specific decoders or key derivation.
    fn try_builder<B: ProofBuild>(
        &self,
        builder: &B,
        commit: Commitment,
        proof: RangeProof,
        format: Format,
    ) -> Result<Option<Found>, ScanError> {
        let secp = self.keychain.secp();
        let nonce = builder.rewind_nonce(secp, &commit).map_err(|_| ScanError)?;
        let Ok(info) = secp.rewind_bullet_proof(commit, nonce, None, proof) else {
            return Ok(None);
        };
        self.check_rewound(builder, format, commit, proof, info.value, info.message)
    }

    fn check_rewound<B: ProofBuild>(
        &self,
        builder: &B,
        format: Format,
        commit: Commitment,
        proof: RangeProof,
        amount: u64,
        message: ProofMessage,
    ) -> Result<Option<Found>, ScanError> {
        let [_, _, _, depth, path @ ..] = message.as_bytes() else {
            return Err(ScanError);
        };
        if path.len() != 16 {
            return Err(ScanError);
        }
        // A nonce hit alone does not establish ownership. Use the upstream
        // path layout solely to reconstruct the commitment, even when the
        // message header is unsupported. Never accept a clamped depth.
        let candidate_depth = match format {
            Format::Legacy => 3,
            Format::Modern => (*depth).min(4),
        };
        let candidate = Identifier::from_serialized_path(candidate_depth, path);
        let opens = |switch| {
            self.keychain
                .commit(amount, &candidate, switch)
                .map(|expected| expected == commit)
                .map_err(|_| ScanError)
        };
        if !opens(SwitchCommitmentType::Regular)? {
            if opens(SwitchCommitmentType::None)? {
                return Err(ScanError);
            }
            return Ok(None);
        }
        if *depth > 4 {
            return Err(ScanError);
        }
        let secp = self.keychain.secp();
        let (key_id, switch) = builder
            .check_output(secp, &commit, amount, message)
            .map_err(|_| ScanError)?
            .ok_or(ScanError)?;
        if switch != SwitchCommitmentType::Regular || key_id != candidate {
            return Err(ScanError);
        }
        // Rewind is not a range check. Verify each recognized proof in
        // addition to the chain layer's independent coverage guarantees.
        proof::verify(secp, commit, proof, None).map_err(|_| ScanError)?;
        let path = classify(&key_id);
        Ok(Some(Found {
            amount,
            key_id,
            path,
        }))
    }
}

/// Relate a known-class path to this instance's branches.
pub fn origin(path: &KeyPath, state: &BranchState) -> Origin {
    match *path {
        KeyPath::Stateless { .. } => Origin::Stateless,
        KeyPath::Legacy { .. } => Origin::Legacy,
        KeyPath::Branch { branch, .. } => {
            if state.current() == Some(branch) {
                Origin::CurrentBranch
            } else if state.branches().contains(&branch) {
                Origin::EarlierBranch
            } else {
                Origin::ForeignBranch
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grin_keychain::ExtKeychain;

    // Inject the candidate at the rewind boundary so the test is deterministic.
    // A random false hit must not stop the scan or become an owned output.
    #[test]
    fn a_nonce_hit_is_not_proof_of_ownership() -> Result<(), ScanError> {
        let local = ExtKeychain::from_seed(&[7; 32], true).map_err(|_| ScanError)?;
        let other = ExtKeychain::from_seed(&[9; 32], true).map_err(|_| ScanError)?;
        let r = OutputRewinder::new(&local, None);
        let id = ExtKeychain::derive_key_id(3, 0, 0, 17, 0);
        let kind = SwitchCommitmentType::Regular;
        let candidate = r
            .modern
            .proof_message(local.secp(), &id, kind)
            .map_err(|_| ScanError)?;
        let foreign = other.commit(42, &id, kind).map_err(|_| ScanError)?;
        let owned = local.commit(42, &id, kind).map_err(|_| ScanError)?;
        let rp =
            proof::create(&local, &r.modern, 42, &id, kind, owned, None).map_err(|_| ScanError)?;
        assert_eq!(
            r.check_rewound(&r.modern, Format::Modern, foreign, rp, 42, candidate)?,
            None
        );
        let invalid = ProofMessage::from_bytes(&[255; 20]);
        assert_eq!(
            r.check_rewound(&r.modern, Format::Modern, foreign, rp, 42, invalid)?,
            None
        );
        let legacy = r.legacy.as_ref().ok_or(ScanError)?;
        let old = legacy
            .proof_message(local.secp(), &id, kind)
            .map_err(|_| ScanError)?;
        assert_eq!(
            r.check_rewound(legacy, Format::Legacy, foreign, rp, 42, old)?,
            None
        );
        assert_eq!(r.rewind(owned, rp)?.ok_or(ScanError)?.key_id, id);
        Ok(())
    }
}
