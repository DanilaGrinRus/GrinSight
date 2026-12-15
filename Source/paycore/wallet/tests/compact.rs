//! GS-06 research only. This test uses public synthetic data and never writes
//! wallet state. A short record is not a range proof or evidence of coverage.
//! Based on the supplied GrinSight-compact-scan probe.c and the vendored
//! secp256k1-zkp 0.8.0 single-output Bulletproof transcript.
#![forbid(unsafe_code)]

use chacha20::{
    cipher::{KeyIvInit, StreamCipher},
    ChaCha20,
};
use fly_paycore_keys::scan::OutputRewinder;
use grin_core::{
    global::{self, ChainTypes},
    libtx::proof::{self, LegacyProofBuilder, ProofBuild, ProofBuilder},
};
use grin_keychain::{ExtKeychain, Identifier, Keychain, SwitchCommitmentType};
use grin_util::secp::{
    constants::{MAX_PROOF_SIZE, SINGLE_BULLET_PROOF_SIZE},
    key::SecretKey,
    pedersen::{Commitment, ProofMessage, RangeProof},
    Secp256k1,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

// Public computation for one Grin commitment with no extra data. The
// generator H is serialized as a commitment of value one and zero blind.
fn short_record(secp: &Secp256k1, commit: Commitment, proof: &RangeProof) -> Option<[u8; 64]> {
    if proof.plen != SINGLE_BULLET_PROOF_SIZE {
        return None;
    }
    let h = secp.commit_value(1).ok()?;
    let parity = ((commit.0[0] & 1) << 1) | (h.0[0] & 1);
    let mut challenge = Sha256::new()
        .chain_update([0u8; 32])
        .chain_update([parity])
        .chain_update(&commit.0[1..])
        .chain_update(&h.0[1..])
        .finalize();
    let bytes = &proof.proof;
    for shift in [0u8, 0, 2] {
        let flags = (bytes[64] >> shift) & 3;
        let parity = (flags >> 1) | ((flags & 1) << 1);
        let start = 65 + 32 * usize::from(shift);
        challenge = Sha256::new()
            .chain_update(challenge)
            .chain_update([parity])
            .chain_update(&bytes[start..start + 64])
            .finalize();
    }
    let mut record = [0; 64];
    record[..32].copy_from_slice(&challenge);
    record[32..].copy_from_slice(&bytes[32..64]);
    Some(record)
}

// Only the test wallet knows the rewind nonce. This deliberately narrow
// prototype stops on scalar overflow or an unrepresentable zero. A real
// implementation would have to fall back to the full proof on any ambiguity.
fn candidate(
    keys: &ExtKeychain,
    builder: &dyn ProofBuild,
    commit: Commitment,
    record: &[u8; 64],
) -> Option<(u64, Identifier)> {
    let secp = keys.secp();
    let nonce = builder.rewind_nonce(secp, &commit).ok()?;
    let mut block = Zeroizing::new([0u8; 64]);
    ChaCha20::new((&nonce.0).into(), &[0u8; 12].into()).apply_keystream(block.as_mut());
    let alpha = SecretKey::from_slice(secp, &block[..32]).ok()?;
    let mut rho = SecretKey::from_slice(secp, &block[32..]).ok()?;
    let x = SecretKey::from_slice(secp, &record[..32]).ok()?;
    let mut message = SecretKey::from_slice(secp, &record[32..]).ok()?;
    rho.mul_assign(secp, &x).ok()?;
    message.add_assign(secp, &rho).ok()?;
    message.add_assign(secp, &alpha).ok()?;
    if message.0[..4] != [0; 4] || message.0[7] > 4 {
        return None;
    }
    let value = u64::from_be_bytes(message.0[24..].try_into().ok()?);
    let payload = ProofMessage::from_bytes(&message.0[4..24]);
    let (id, switch) = builder.check_output(secp, &commit, value, payload).ok()??;
    if switch != SwitchCommitmentType::Regular || keys.commit(value, &id, switch).ok()? != commit {
        return None;
    }
    Some((value, id))
}

fn compare(keys: &ExtKeychain, builder: &dyn ProofBuild, commit: Commitment, full: RangeProof) {
    let secp = keys.secp();
    proof::verify(secp, commit, full, None).unwrap();
    let expected = OutputRewinder::new(keys, None)
        .rewind(commit, full)
        .unwrap()
        .unwrap();
    let record = short_record(secp, commit, &full).unwrap();
    let (value, path) = candidate(keys, builder, commit, &record).unwrap();
    assert!(value == expected.amount && path == expected.key_id);

    let other = ExtKeychain::from_seed(&[2; 32], false).unwrap();
    assert!(candidate(&other, &LegacyProofBuilder::new(&other), commit, &record).is_none());
    assert!(candidate(&other, &ProofBuilder::new(&other), commit, &record).is_none());
    let mut altered = record;
    altered[40] ^= 1;
    assert!(candidate(keys, builder, commit, &altered).is_none());

    // Counterexample to using a candidate as a verification result.
    let mut corrupt = full;
    corrupt.proof[500] ^= 1;
    assert_eq!(short_record(secp, commit, &corrupt), Some(record));
    assert!(proof::verify(secp, commit, corrupt, None).is_err());
    assert!(OutputRewinder::new(keys, None)
        .rewind(commit, corrupt)
        .is_err());
    corrupt.plen -= 1;
    assert!(short_record(secp, commit, &corrupt).is_none());
}

#[test]
fn short_candidates_match_all_three_fixed_v1_openings() {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let keys = ExtKeychain::from_seed(&[1; 32], false).unwrap();
    let builder = LegacyProofBuilder::new(&keys);
    for data in [
        include_bytes!("v1/legacy.bin"),
        include_bytes!("v1/other.bin"),
        include_bytes!("v1/reward.bin"),
    ] {
        let (commit, proof) = data.split_at(33);
        let mut full = RangeProof {
            proof: [0; MAX_PROOF_SIZE],
            plen: proof.len(),
        };
        full.proof[..full.plen].copy_from_slice(proof);
        compare(
            &keys,
            &builder,
            Commitment(commit.try_into().unwrap()),
            full,
        );
    }
}

#[test]
fn short_candidates_match_modern_openings_and_cannot_authenticate_order() {
    global::set_local_chain_type(ChainTypes::AutomatedTesting);
    let keys = ExtKeychain::from_seed(&[1; 32], false).unwrap();
    let builder = ProofBuilder::new(&keys);
    let mut records = Vec::new();
    for (index, amount) in [(5, 0), (10, 2_000_000_000), (1_000_003, u64::MAX)] {
        let id = ExtKeychain::derive_key_id(4, 7, 0, 99_937, index);
        let kind = SwitchCommitmentType::Regular;
        let commit = keys.commit(amount, &id, kind).unwrap();
        let full = proof::create(&keys, &builder, amount, &id, kind, commit, None).unwrap();
        compare(&keys, &builder, commit, full);
        records.push((commit, short_record(keys.secp(), commit, &full).unwrap()));
    }
    assert!(candidate(&keys, &builder, records[0].0, &records[1].1).is_none());
    // Reordering matched pairs, omitting an entry or repeating a pair is
    // invisible to local recognition. The full ordered source is mandatory.
    for order in [[2usize, 1, 0].as_slice(), &[0, 2], &[0, 1, 1]] {
        assert!(order.iter().all(|&i| {
            let (commit, bytes) = records[i];
            candidate(&keys, &builder, commit, &bytes).is_some()
        }));
    }
}
