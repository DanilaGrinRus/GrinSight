# Base of the vendored emissary-core

crates.io `emissary-core` 0.4.0, archive SHA-256
`e692804ee14aabec450229057249c72e05c99c078fbaac36c611e583bad83312`.
Upstream revision [eepnet/emissary](https://github.com/eepnet/emissary/tree/809e73faf894f5943ba760cd2ef9628b525ea459/emissary-core).

The path dependency changes only the normalized manifest and the P-256
public key adapter. It uses p256 0.14.0 with alloc and ecdsa, no default
features. Validate the length of each untagged point before conversion.
I2P still uses 64-byte x || y keys and 64-byte r || s signatures.
The public verification vector is in paycore/i2p/tests/emissary_p256.rs.

Retain Cargo.toml.orig verbatim as upstream workspace metadata. Omit the
upstream Cargo.lock because the consuming application owns dependency
resolution. Keep all upstream test vectors and source notices. local.patch
also includes the upstream [MIT license](https://github.com/eepnet/emissary/blob/809e73faf894f5943ba760cd2ef9628b525ea459/LICENSE)
from the workspace root, SHA-256 `fb4cc7c152ac9175a77b032b8337321fa4df79cdf3ca2114a74b901cf3d73ce6`.

Check from Source with `tools-audit/check-vendor-crate.sh emissary-core-0.4.0-p256 <emissary-core-0.4.0.crate>`.
