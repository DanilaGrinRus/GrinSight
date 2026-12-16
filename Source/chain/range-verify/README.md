# GrinSight · M6

This verifier accepts only GrinSight's optimized join Image ID, a Succinct
receipt starting at the empty tree, the exact authenticated continuation state
and its exact bitmap. The verifier does not know the network, branch or block
height. The caller must bind the result to a selected, verified v3+ header,
including both roots and the exact PMMR size. Even a valid point does not
provide a wallet rewind or authenticate earlier spent outputs.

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
