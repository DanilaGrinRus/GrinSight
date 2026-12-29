# grin-history-verify

Standalone verifier of the ZK history proof of the Grin header chain, as specified in [grin-rfcs#96](https://github.com/mimblewimble/grin-rfcs/pull/96) §4 and §6. This is milestone M4 of the funding request.

The crate sits at `Source/chain/history-verify`. For the context check it uses two neighbours, included in this folder: `Source/chain/headers` (GrinSight's header rules) and `Source/vendor/grin` (Grin 5.5.2).

A receipt proves that the pinned header verification program checked every Grin Mainnet header from genesis to an endpoint. This crate checks that receipt on a CPU. It has no wallet state, no network access and no configuration. It pins the genesis state and selects a single outer image from the endpoint height in the 264-byte journal.

| Endpoint height | Required RISC Zero Image ID |
|---|---|
| Below 4 149 868 | `8a6b7979c2d26e891a41c7fed254e5785f6421e21c406496266e7b4e7c277cf7` |
| 4 149 868 or higher | `1c99e2d29577e11b24d5b95379068a39bbbeed7d6b5c0c9fb9013e3d54cd1da7` |

At the GSZKR 0.4.6 boundary the block hash must be `0002ffdfdaa5798397117efe944ec90325cbe38b6ef62806868ccf02bea6ec1f` and cumulative work must equal 2 380 867 795 415 769. Above it, work must increase strictly. The cut_header receipt proves descent from the fixed base. If the boundary is within the context window, the verifier also checks that block directly. The wallet still has to establish membership in the selected chain.

The embedded ID and the full receipt journal must agree with the local selection. The CLI and `VerifiedEndpoint::image_id()` report the verified program. `IMAGE_ID` is the active catalog ID.

## Use

```sh
cargo build --release
./target/release/grin-history-verify tests/data/GrinSight-Mainnet-4134220.gsz
```

```
VALID point (receipt + context)
image_id            8a6b7979c2d26e891a41c7fed254e5785f6421e21c406496266e7b4e7c277cf7
height              4134220
header_hash         000210900ccc555f91b593d23bf0dde0188ca31571280b3b996d680dc2fac3fb
total_work          2379604204609307
header_mmr_root     635f26f416fcc8121b7a31996c7c50339bc75d0d4c02244b1f4e2054701d2545
context_commitment  0a9632aabb22b32d40610c0d54277bd6eca9449a6259d0486698b4a613c34271
```

The exit code is 0 only if every check passes.

The verifier accepts two kinds of file:

- **receipt container** (`GRINGP1`): the receipt checks of §6;
- **point file** (`GRINPT1`): a receipt followed by its context. For a point file, the verifier also:
  - rebuilds the header verifier at the endpoint;
  - checks the context commitment;
  - checks the proof of work of every context header.

As a library:

```rust
let endpoint = grin_history_verify::verify(&container)?;                       // receipt only
let point = grin_history_verify::context::VerifiedPoint::open(&point_bytes)?;  // receipt + context
```

## Features

| Feature | Dependencies | What it checks |
|---|---|---|
| none (`--no-default-features`) | `risc0-zkvm` 3.1.0 (`disable-dev-mode`), `bincode` 1.3.3 | receipt only |
| `context` (default) | plus grin-core and the header rules (`../headers`) | receipt and context |

The receipt-only build contains no Grin or GrinSight code.

## Tests

```sh
cargo test --release
```

The verifier also accepts the point extended to height 4 134 284 on 8 Dec 2026 (`M3-prover/demo/mainnet-extension`).

The tests use the real Mainnet point at height 4 134 220 (`tests/data`):

- the real point is accepted, with its exact endpoint;
- every journal field is bound: tag, image ID, genesis endpoint, and each field of the endpoint;
- a damaged seal is refused;
- trailing and missing bytes are refused;
- damage to the context is refused;
- 300 random single-byte flips over the whole file are all refused.

Agreement tests compare the wallet and standalone verifiers at 4 134 220, 4 144 219 and 4 149 868. The release test binds all 112 endpoint bytes and the full header to the M5.1 journal and checks the embedded M5. To include the four extension and base vectors and both pre-cutover rejection cases, set `GSZKR_046_KIT` to the directory containing `points` and `negative`, then run `cargo test --locked gszkr_046 -- --ignored`.

A `cargo-fuzz` target is in `fuzz/`.

## Measurements

Linux VM, release build, one process per check:

- point file: about 28 ms;
- receipt only: about 20 ms.

## Finding: context headers needed a proof-of-work check

A Grin header hash covers only the proof of work. The other header fields are bound to it by the PoW itself. The context commitment binds the endpoint header, the difficulty window and the MMR peaks. The other fields of the older context headers, however (output, range-proof and kernel roots, MMR sizes, kernel offset), could be changed without breaking the hash chain. Before this fix, 13 of 300 random flips in those fields were accepted.

The endpoint and everything used to continue validation were never affected. Still, the same endpoint then had many byte-different point files, and unchecked bytes reached the verifier's state. This crate now checks the PoW of every context header, which costs about 7 ms. grin-rfcs#96 §4 should require it.

## Not yet

- **Reproducible image ID.** It depends on publishing the header verification program (M2).
- **Phone measurements.**
- **Standalone context rules.** The `context` feature still reuses GrinSight's `headers` crate for the header rules. Making it standalone means extracting those rules into a crate of their own.

## Offline M3 and M5 verification

From this crate, with the vendored dependencies available, run

```sh
cargo run --locked --offline --example verify-pair -- ../base-point/tests/data/GrinSight-Mainnet-4149868.gsz ../fly-chain/src/node/GrinSight-Mainnet-4149868.gskpoint
```

The example checks both receipts, reconstructs the kernel PMMR root from
the supplied peaks and compares it to the M3 endpoint. M5 is experimental.
The result covers the stated boundary only. Network tip selection, unspent
outputs and the status of individual payments require separate checks.
