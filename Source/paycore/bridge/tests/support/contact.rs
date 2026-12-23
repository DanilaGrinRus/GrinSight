//! Transport keys of the test profiles, for delivery.rs and runner.rs.
use super::{Checked, TestResult};
use grin_util::secp::key::{PublicKey, SecretKey};

/// The transport secret of test profile `seed` and the key that belongs to it.
pub(super) fn secret(seed: u8) -> [u8; 32] {
    let mut s = [0u8; 32];
    s[31] = seed;
    s
}
pub(super) fn contact(seed: u8) -> TestResult<[u8; 32]> {
    let secp = grin_util::static_secp_instance();
    let secp = secp.lock();
    let sk = SecretKey::from_slice(&secp, &secret(seed)).checked()?;
    Ok((*PublicKey::from_secret_key(&secp, &sk).checked()?.serialize_vec(&secp, true).get(1..33).checked()?)
        .try_into()
        .checked()?)
}
