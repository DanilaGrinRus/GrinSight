# GrinSight · M6

The outer M6 file tag selects one container, 328-byte journal and pinned RISC Zero program. The verifier requires a Succinct receipt from the empty state and checks the exact journal, peaks, bitmap, leaves and unspent count.

| Point | Container | Journal | Required Image ID |
|---|---|---|---|
| `GRINRPT1` | `GRINRC1\0` | `GRINRR1\0` | `3406cc9b92ab4932bc30b5e1f6a7b474c13e320a88a1954bee3d2185b56ac90e` |
| `GRINRPT2` | `GRINRC2\0` | `GRINRT1\0` | `df6f256b475196aaf0bb4d37fd0c794a6af7979f9ea5e029a0c8eae6dfdd168f` |

The bundled GSZKR 0.4.6 base at 4 149 868 uses v1. A v2 transport may carry either format. The verified file version is available from `RangeProofPoint::version()`.

The verifier does not know the network, branch or block height. The caller must bind the result to a selected, verified v3+ header, including both roots and the exact PMMR size, and compare `RangeProofPoint::bitmap()` with local state at that height. Even a valid point does not provide a wallet rewind or authenticate earlier spent outputs.

## Local profile contract

The default policy is optional. A local profile can require a verified point
or a separate native check. Corrupt policy, missing required material, failure
to bind a point to the selected chain or an unverified gap prevent readiness.
Only a complete, validated replacement may supersede an earlier point.
A restart must verify the data again. Network messages and wallet data cannot
change this policy or supply a trusted Image ID.

## Provenance

Adapted from M6 Optimized-20261215, Source/verify, with its public model
vectors and synthetic test point, under MIT OR Apache-2.0. See LICENSE-MIT
and LICENSE-APACHE. Changes include strict resource bounds, bincode stream
decoding, panic containment, validation of all continuation fields and tests.
The synthetic point has a real receipt for a simulated tree. It is compiled
only into tests. No guest program or proving dependencies are needed.

Run `cargo test --locked --offline` in this directory.

To check both formats on all four public GSZKR 0.4.6 vectors, set `GSZKR_046_KIT` to the directory containing `points`, then run `cargo test --locked --offline gszkr_046 -- --ignored`.
