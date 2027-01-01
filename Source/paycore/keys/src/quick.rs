//! Knowing an own output by 64 bytes of its range proof (ADR-094).
//!
//! The prover hides the amount and the message in `alpha`, and the proof has
//! `mu = -(alpha + rho * x)`. The owner of the nonce has `alpha` and `rho`; the
//! challenge `x` is a hash of public data. So `x` and `mu` are all a search
//! needs. The library reads them out of a whole proof only, hence its
//! derivation of two scalars from a nonce is repeated here; tests compare the
//! two on proofs of both formats.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]
use grin_util::secp::key::SecretKey;
use grin_util::secp::pedersen::ProofMessage;
use grin_util::secp::Secp256k1;

/// `x`, then `mu`.
pub const QUICK_LEN: usize = 64;

/// The order of the curve, big-endian: a scalar is below it.
const ORDER: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xfe,
    0xba, 0xae, 0xdc, 0xe6, 0xaf, 0x48, 0xa0, 0x3b, 0xbf, 0xd2, 0x5e, 0x8c, 0xd0, 0x36, 0x41, 0x41,
];

fn quarter(state: &mut [u32; 16], [a, b, c, d]: [usize; 4]) {
    let mut step = |to: usize, from: usize, mixed: usize, turn: u32| {
        let added = state.get(from).copied().unwrap_or_default();
        let sum = match state.get_mut(to) {
            Some(word) => { *word = word.wrapping_add(added); *word }
            None => return,
        };
        if let Some(word) = state.get_mut(mixed) { *word = (*word ^ sum).rotate_left(turn); }
    };
    step(a, b, d, 16);
    step(c, d, b, 12);
    step(a, b, d, 8);
    step(c, d, b, 7);
}

/// `secp256k1_scalar_chacha20` of the library with index 0: `alpha` and `rho`.
fn scalars(nonce: &[u8; 32]) -> Option<[[u8; 32]; 2]> {
    // more than one round is needed once in 2^127 nonces
    for round in 0..4u32 {
        let mut start = [0u32; 16];
        start.get_mut(..4)?.copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
        for (word, bytes) in start.iter_mut().skip(4).zip(nonce.chunks_exact(4)) {
            *word = u32::from_le_bytes(bytes.try_into().ok()?);
        }
        *start.last_mut()? = round;
        let mut state = start;
        for _ in 0..10 {
            for places in [
                [0, 4, 8, 12], [1, 5, 9, 13], [2, 6, 10, 14], [3, 7, 11, 15],
                [0, 5, 10, 15], [1, 6, 11, 12], [2, 7, 8, 13], [3, 4, 9, 14],
            ] {
                quarter(&mut state, places);
            }
        }
        let mut out = [0u8; 64];
        for ((bytes, word), first) in out.chunks_exact_mut(4).zip(state).zip(start) {
            bytes.copy_from_slice(&word.wrapping_add(first).to_le_bytes());
        }
        let (one, two) = out.split_at(32);
        let (one, two): ([u8; 32], [u8; 32]) = (one.try_into().ok()?, two.try_into().ok()?);
        if one < ORDER && two < ORDER { return Some([one, two]); }
    }
    None
}

/// The amount and the message under `nonce`; `None` if the output is not of
/// the nonce's owner. As with the library, a hit is a candidate only.
pub(crate) fn open(secp: &Secp256k1, nonce: &SecretKey, quick: &[u8; QUICK_LEN]) -> Option<(u64, ProofMessage)> {
    let (x, mu) = quick.split_at(32);
    let [alpha, rho] = scalars(&nonce.0)?;
    let mut sum = SecretKey::from_slice(secp, &rho).ok()?;
    sum.mul_assign(secp, &SecretKey::from_slice(secp, x).ok()?).ok()?;
    sum.add_assign(secp, &SecretKey::from_slice(secp, mu).ok()?).ok()?;
    sum.add_assign(secp, &SecretKey::from_slice(secp, &alpha).ok()?).ok()?;
    let (zeros, rest) = sum.0.split_at(4);
    if zeros != [0; 4] { return None; }
    let (message, value) = rest.split_at(20);
    Some((u64::from_be_bytes(value.try_into().ok()?), ProofMessage::from_bytes(message)))
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
    use super::*;
    use grin_core::libtx::proof::{self, LegacyProofBuilder, ProofBuild, ProofBuilder};
    use grin_keychain::{ExtKeychain, Keychain, SwitchCommitmentType};
    use grin_util::secp::constants::GENERATOR_H;
    use grin_util::secp::pedersen::{Commitment, RangeProof};
    use sha2::{Digest, Sha256};

    type Checked = Result<(), Box<dyn std::error::Error>>;

    /// `x` and `mu` of a proof, as the maker of the file works them out.
    pub(crate) fn quick(commit: &Commitment, proof: &RangeProof) -> [u8; QUICK_LEN] {
        let link = |before: [u8; 32], signs: u8, points: &[u8]| -> [u8; 32] {
            Sha256::new().chain_update(before).chain_update([signs]).chain_update(points).finalize().into()
        };
        let signs = proof.proof[64];
        let pair = |one: u8, two: u8| u8::from(signs & one != 0) * 2 + u8::from(signs & two != 0);
        // the sign of H itself: its y is not a square
        let first = link([0; 32], (commit.0[0] & 1) * 2 + 1, &[&commit.0[1..], &GENERATOR_H[..32]].concat());
        let y = link(first, pair(1, 2), &proof.proof[65..129]);
        let z = link(y, pair(1, 2), &proof.proof[65..129]);
        let x = link(z, pair(4, 8), &proof.proof[129..193]);
        let mut out = [0; QUICK_LEN];
        out[..32].copy_from_slice(&x);
        out[32..].copy_from_slice(&proof.proof[32..64]);
        out
    }

    /// The library and the short way say the same of every proof: own and
    /// foreign, of both formats, with every size of amount.
    #[test]
    fn the_short_way_agrees_with_the_library() -> Checked {
        let ours = ExtKeychain::from_seed(&[7; 32], true)?;
        let theirs = ExtKeychain::from_seed(&[9; 32], true)?;
        let secp = ours.secp();
        let kind = SwitchCommitmentType::Regular;
        let mut opened = 0;
        for n in 0..48u32 {
            let amount = if n % 6 == 5 { u64::MAX >> n } else { u64::from(n) * 60_000_000_007 + 1 };
            let id = ExtKeychain::derive_key_id(3, 0, 0, n * 77, 0);
            for (own, keys) in [(true, &ours), (false, &theirs)] {
                let commit = keys.commit(amount, &id, kind)?;
                let (modern, legacy) = (ProofBuilder::new(keys), LegacyProofBuilder::new(keys));
                let (m, l) = (ProofBuilder::new(&ours), LegacyProofBuilder::new(&ours));
                for (proof, nonce) in [
                    (proof::create(keys, &modern, amount, &id, kind, commit, None)?, m.rewind_nonce(secp, &commit)?),
                    (proof::create(keys, &legacy, amount, &id, kind, commit, None)?, l.rewind_nonce(secp, &commit)?),
                ] {
                    let short = open(secp, &nonce, &quick(&commit, &proof));
                    let long = secp.rewind_bullet_proof(commit, nonce, None, proof).ok();
                    assert_eq!(short.as_ref().map(|(value, message)| (*value, message.as_bytes().to_vec())),
                        long.as_ref().map(|info| (info.value, info.message.as_bytes().to_vec())), "{n} {own}");
                    assert_eq!(short.is_some(), own, "{n}");
                    opened += usize::from(short.is_some_and(|(value, _)| value == amount));
                }
            }
        }
        assert_eq!(opened, 96);
        Ok(())
    }

    /// Proofs the library opens, with their 64 bytes: the maker of the file is
    /// in another workspace, and its own function is held to this list there
    /// (`fly-chain`, `old/heads.rs`). A wrong number would hide a coin.
    #[test]
    fn the_maker_of_the_file_has_proofs_to_answer_to() -> Checked {
        let keys = ExtKeychain::from_seed(&[7; 32], true)?;
        let secp = keys.secp();
        let kind = SwitchCommitmentType::Regular;
        let mut list = String::new();
        let mut signs = std::collections::BTreeSet::new();
        for n in 0..24u32 {
            let amount = u64::from(n) * 60_000_000_007 + 1;
            let id = ExtKeychain::derive_key_id(3, 0, 0, n, 0);
            let commit = keys.commit(amount, &id, kind)?;
            let builder = ProofBuilder::new(&keys);
            let proof = proof::create(&keys, &builder, amount, &id, kind, commit, None)?;
            let short = quick(&commit, &proof);
            let nonce = builder.rewind_nonce(secp, &commit)?;
            assert_eq!(open(secp, &nonce, &short).map(|(value, _)| value), Some(amount));
            assert_eq!(secp.rewind_bullet_proof(commit, nonce, None, proof)?.value, amount);
            signs.insert((commit.0[0] & 1, proof.proof[64] & 15));
            for bytes in [&commit.0[..], &proof.proof[..proof.plen], &short[..]] {
                for byte in bytes { list.push_str(&format!("{byte:02x}")); }
                list.push(' ');
            }
            list.push('\n');
        }
        assert!(signs.len() > 12, "too few cases of the signs: {}", signs.len());
        let kept = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/quick-proofs.txt");
        if std::fs::read_to_string(&kept).unwrap_or_default().replace('\r', "") != list {
            let fresh = std::env::temp_dir().join("quick-proofs.txt");
            std::fs::write(&fresh, &list)?;
            return Err(format!("{} differs, see {}", kept.display(), fresh.display()).into());
        }
        Ok(())
    }
}
