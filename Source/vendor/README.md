# Code of others in this folder

Every folder here is an exact upstream source plus one patch. Nothing else
differs; the check rebuilds the folder from the source and the patch and
compares it byte for byte.

| Folder | Upstream | Base | Local patch | Check |
|---|---|---|---|---|
| `emissary-core-0.4.0-p256` | crates.io `emissary-core` 0.4.0 | archive SHA-256 `e692804e…` | P-256 adapter, session refresh, fixed-width routing distances, upstream MIT license | `tools-audit/check-vendor-crate.sh emissary-core-0.4.0-p256 <crate>` |
| `grin` | github.com/mimblewimble/grin | commit `27958344` (master, 2026-11-20), crates `chain core keychain p2p store util` | 18 files, +1541 −53 lines; by purpose in `PATCHES.md` | `tools-audit/check-vendor-grin.sh <grin checkout>` |
| `grin-wallet-upstream` | github.com/mimblewimble/grin-wallet | commit `f097811e` (tag v5.5.1), crates `libwallet util`, without the parts listed in its `REMOVED.md` | manifests, stateless receive (#844), Slatepack checks, age 0.10, and the joints of the removed parts | `tools-audit/check-vendor-grin-wallet.sh <grin-wallet checkout>` |
| `scrypt-0.9-research` | crates.io `scrypt` 0.9.0 | archive SHA-256 `ba0aaf39…` | 2 files, +8 −3: buffers wiped (`zeroize`) | `tools-audit/check-vendor-crate.sh scrypt-0.9-research <crate>` |

Each folder has `BASE.md` (where it comes from, what the patch is for, which
files exist only here) and `local.patch`; `OMITTED.txt` lists upstream files
not copied (tests, test data, benches) where there are any.

The checks compare bytes: run them on a checkout with LF line endings (Linux,
WSL, or `git archive`), not on a Windows working copy with `core.autocrlf`.

The crates Cargo downloads (`Source/vendor-crates`, `ui/vendor-crates`) are not
in the repository; they are pinned by `Cargo.lock` checksums and the offline
release inputs (`Documents/OFFLINE-RELEASE-INPUTS.md`).

Rule: an update of upstream code, a change to the patch, and own code are
three different commits. A change to a file here also changes its
`local.patch` (and, for Grin, its row in `PATCHES.md`) in the same commit.
