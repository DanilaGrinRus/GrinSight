//! Temporary admission list for the 3.1.0 verifier. Matching the complete
//! artifact never substitutes for checking its receipt or chain context.
use sha2::{Digest, Sha256};
use std::io;

pub(super) const M3: &str = "eeb49ce9391bb0ae22d584a7e01dfcf42a690489ac99d07fb6c823c1c1c603ef";
pub(super) const M5: &str = "88ac34bff148bd1ea527c0203596239d90eefa96133a686ce3d2d055cf3ffdf1";
pub(super) const M51: &str = "7f7811a077709c8aa31d48b52ef314f6b1c37d81d3581b717e4b2b294e89f9b5";
pub(in crate::node) const M6: &str =
    "553b07e723926db27a45e2fded508daa9e09c25b2cd9e5b19ed7bf82d9b318db";
const OLD_M3: &str = "928af89319297f29582123a0d56532ca4d03aee103bb672b587ce824d989f882";
const OLD_M5: &str = "a2cce71a743b7e61baf89c2ede642eeedde75b1960ccbc5e00904d580417817a";

pub(in crate::node) fn check(bytes: &[u8], pin: &str) -> io::Result<()> {
    if format!("{:x}", Sha256::digest(bytes)) != pin {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unrecognized ZeroRisk artifact SHA-256",
        ));
    }
    Ok(())
}

pub(super) fn previous_profile() -> io::Result<()> {
    check(super::pair::OLD_M3, OLD_M3)?;
    check(super::pair::OLD_M5, OLD_M5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_artifacts_only() -> io::Result<()> {
        for (raw, pin) in [
            (super::super::RELEASE_RECEIPT, M3),
            (super::super::RELEASE_KERNELS, M5),
            (super::super::RELEASE_HISTORY, M51),
            (
                include_bytes!("../GrinSight-Mainnet-4149868.gsrpoint").as_slice(),
                M6,
            ),
            (super::super::pair::OLD_M3, OLD_M3),
            (super::super::pair::OLD_M5, OLD_M5),
        ] {
            check(raw, pin)?;
            let mut copy = raw.to_vec();
            copy[0] ^= 1;
            assert!(check(&copy, pin).is_err());
            assert!(check(&raw[1..], pin).is_err());
        }
        Ok(())
    }
}
