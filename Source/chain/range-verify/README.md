# Outputs of a point

The receipt in `base.gszkr` names the state of the outputs at the block of the
point: how many leaves the output MMR has, how many of them are unspent, the
roots and a digest. The peaks of both trees and the bitmap of unspent leaves come
next to it in the file. This crate compares them with that state.

It does not verify the receipt and knows no block: `chain/base-point` does both.
A point proves neither old spends nor the age of rewards.

## Provenance

Adapted from M6 Optimized-20261215, Source/verify, with its public model vectors
and synthetic test point, under MIT OR Apache-2.0. See LICENSE-MIT and
LICENSE-APACHE. The verification of receipts of RISC Zero 3.1.0 was removed in
0.6.7. The synthetic point is compiled only into tests, and its receipt is not
looked at.

Run `cargo test --locked --offline` in this directory.
