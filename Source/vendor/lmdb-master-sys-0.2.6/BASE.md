# Base of the vendored lmdb-master-sys

crates.io `lmdb-master-sys` 0.2.6, archive SHA-256
`aaeb9bd22e73bd1babffff614994b341e9b2008de7bb73bf1f7e9154f1978f8b`,
with `local.patch` applied (1 file):

- `build.rs`: `advapi32` is linked when the *target* is Windows
  (`CARGO_CFG_TARGET_OS`), not when the build script itself runs on Windows;
  this matters when building for Android or Linux from Windows.

`OMITTED.txt` lists the upstream test database not copied here (2 files).
`.cargo-checksum.json` exists only here (left by `cargo vendor`; its entry for
`build.rs` is the upstream one, and Cargo does not read it for a path
dependency).

Check: `tools-audit/check-vendor-crate.sh lmdb-master-sys-0.2.6 <lmdb-master-sys-0.2.6.crate>`
