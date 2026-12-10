# Base of the vendored Grin

The crates in this folder (`chain`, `core`, `keychain`, `p2p`, `store`, `util`
and the workspace `Cargo.toml`) are a copy of

    https://github.com/mimblewimble/grin
    commit 27958344011ee5a306a13e5a94552e2163b10450 (master, 2026-11-20)

with the local changes in `local.patch` applied. The commit is later than the
`v5.5.2` tag (`dbaff34f`): it already has the changes that followed that release.
It was found by comparing this folder with the last 60 commits of `master`;
`2d612dbf` gives the same six crates.

- `local.patch` — every difference from the base in files kept here: 18 files.
  `PATCHES.md` explains the changes by purpose; the patch is the complete list.
  Since 0.5.2B-ref every changed file has a row in `PATCHES.md`.
- `OMITTED.txt` — upstream files of these crates not copied here (tests,
  test data, fuzz targets): 67 files.
- `p2p/src/header_proof.rs` exists only here.

Check, with a checkout of upstream at hand:

    tools-audit/check-vendor-grin.sh /path/to/grin

It rebuilds the folder from the commit and the patch and compares it with this
one, byte for byte. Run it in the release build before anything is compiled.
