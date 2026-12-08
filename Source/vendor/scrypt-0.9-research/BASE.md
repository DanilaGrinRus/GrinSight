# Base of the vendored scrypt

crates.io `scrypt` 0.9.0, archive SHA-256
`ba0aaf3911fff0d942c10a49779de7754699810fc7dbe3df515613b2ecc8195a`
(RustCrypto/password-hashes `70063ea6`, path `scrypt`), with `local.patch`
applied (2 files):

- `Cargo.toml`: `zeroize` as a dependency.
- `src/lib.rs`: the B, V and T buffers are `zeroize::Zeroizing`; the KDF is
  unchanged. See `FLY_RESEARCH_ORIGIN.md` for what this does and does not
  cover.

`OMITTED.txt` lists `CHANGELOG.md` and `benches/lib.rs`, not copied here.
`FLY_RESEARCH_ORIGIN.md` exists only here.

Check: `tools-audit/check-vendor-crate.sh scrypt-0.9-research <scrypt-0.9.0.crate>`
