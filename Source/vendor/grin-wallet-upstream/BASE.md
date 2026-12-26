# Base of the vendored grin-wallet

The crates in this folder (`libwallet`, `util`, with `LICENSE` and
the workspace `Cargo.toml`) are a copy of

    https://github.com/mimblewimble/grin-wallet
    commit f097811ee953fc81be4e70435d6ef845b6b2e8c9 (tag v5.5.1)

with the local changes in `local.patch` applied. The upstream parts which this
wallet does not use are left out: `REMOVED.txt` lists them, `REMOVED.md` says
why. Every other upstream file of these two crates is kept.

- `local.patch` — every other difference from the base.
  - Manifests (`Cargo.toml`, `libwallet/Cargo.toml`,
    `util/Cargo.toml`): paths to the pinned Grin crates in `../grin` and a
    small workspace root. The wallet and the host use age 0.10.1.
  - Eight files of `libwallet/src`: the libwallet part of the stateless
    receive proposed upstream for mimblewimble/grin-wallet#844 (see
    `README-FLY.md` for what each file carries). The proposal was later
    rebased onto `staging` (PR #845, `15d5539`), so it is not byte-identical
    to the current form of that pull request.
  - `libwallet/src/slatepack/types.rs` validates encrypted metadata lengths,
    checks the recipient count before writing a 16-bit field, returns errors
    for unsupported envelopes and uses the age 0.10 API. A header length
    shorter than the sender's address is an error, not an overflow.
  - In slate_versions/ser.rs the conversion of exactly 64 bytes to a Dalek
    signature is infallible. Length checks still run before conversion.
- `README-FLY.md` exists only here.

Check, with a checkout of upstream at hand:

    tools-audit/check-vendor-grin-wallet.sh /path/to/grin-wallet

It rebuilds the folder from the commit and the patch and compares it with this
one, byte for byte.
