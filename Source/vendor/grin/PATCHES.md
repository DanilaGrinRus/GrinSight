# Local changes to the vendored Grin (5.5.2)

This copy of the Grin node crates is used by the chain program `fly-chain`.
When the copy is replaced by a newer Grin, each change below has to be
carried over or shown to be no longer needed, and its test run again.

The exact base commit, the complete patch and the check that the two give this
folder are in `BASE.md`, `local.patch` and `tools-audit/check-vendor-grin.sh`
(0.5.2B-ref). This table explains the changes; the patch lists all of them.

The list was started with 0.5.2B. Changes made before that are named from
the history of this repository, not from a full comparison with upstream.

| Where | What | Why | Test |
|---|---|---|---|
| `core/src/ser.rs` | Reject oversized range proofs and retain the decoded length. | Keep the actual proof bytes for verification. | Range proof decoding and native archive comparison. |
| `p2p/src/codec.rs` | Reject trailing bytes in a block message. | Require complete consumption of the block payload. | Block decoding checks. |
| `p2p/src/codec.rs` | A `Headers` message whose count is zero but carries more bytes is `BadMessage`. | Counting on below zero panics with overflow checks: the reading thread ended and the connection stayed open and deaf. | `chain/fly-chain/src/greeting.rs`: `a_headers_message_with_a_wrong_count_closes_the_connection` |
| `core/src/core/block.rs` | The bound of the output and kernel counts of a header uses saturating arithmetic. | The height is only a claim of the sender; the largest one overflowed the bound. | `chain/fly-chain/src/greeting.rs`: `a_header_that_claims_the_largest_height_is_read` |
| `util/src/hex.rs` | Text outside ASCII is refused before it is cut by bytes. | A slate or a file from another person cannot panic the process. | `test_from_hex`; hostile slates in `paycore/wallet` and `paycore/bridge` |
| `util/src/secp_static.rs` | Allow dedicated block verification threads to use their own contexts. | Reduce contention while retaining randomization on every call. | Ordered block replay and restart checks. |
| `core/src/core/pmmr/segment.rs` | Find the first exact pruned hash by lower bound. Walk consecutive positions in postorder from the initial peak map and use it for sibling leaf indices. | Avoid repeated scans during PIBD and archive replay. Merkle proof and root checks are unchanged. | `chain/state/src/archive.rs` tests for exact hash lookup and Grin leaf indices, per-position debug assertions, Mainnet native comparison. |
| `p2p/src/peer.rs` (`send_transaction`, `TrackingAdapter::transaction_received`) | Kernels of a transaction are read with `first()`; nothing is indexed before the transaction is validated. | A message from a peer is not trusted to have the shape of a valid transaction. | `chain/fly-chain/tests/post.rs`: `an_unusable_transaction_from_a_node_keeps_its_connection` (`--features test-net`) |
| `p2p/src/handshake.rs` | Through a local proxy (Tor) the user agent is `MW/Grin 5.5.2 GrinSight/<version>`; directly it is the plain `MW/Grin 5.5.2`. | Nodes can tell GrinSight clients apart without an address being tied to a GrinSight wallet. | `chain/fly-chain` tests of the handshake; the version is kept equal to the window's by a test in `ui/app` |
| `p2p/src/handshake.rs`, `p2p/src/peer.rs` | A connection can be made over a stream the caller opened (the selected route: direct or Tor). | The wallet's chain traffic follows the connection the user chose. | `chain/fly-chain/tests` (route and Tor tests) |
| `p2p/src/header_proof.rs`, `p2p/src/protocol.rs`, `p2p/src/msg.rs`, `p2p/src/codec.rs`, `p2p/src/peers.rs`, `p2p/src/types.rs`, `p2p/src/lib.rs` | Header proofs: `GetHeaderProofs` / `HeaderProofs` messages and `HEADER_PROOF_HIST` (after mimblewimble/grin#3963). | Optional proofs of historical headers; the wallet does not rely on them. | unit tests in `p2p/src/header_proof.rs` and `p2p/src/protocol.rs` |
| `p2p/Cargo.toml` | Small build adjustments made with 0.4.4. `p2p/src/conn.rs` is upstream again since 0.5.3: its change served only the web wallet, which is gone. | See the 0.4.4 commit. | — |
| `core/src/libtx/build.rs`, `core/src/libtx/reward.rs` | The `debug!`/`trace!` lines that wrote values, key identifiers and commitments are removed. | Amounts and key paths of the wallet do not go to a log. | — (removal only) |
| `core/src/pow/cuckarood.rs` | Following the cycle stops after as many steps as the proof has edges. | Edges that lead into a loop without the first edge kept the check running for ever. Such headers come only from the time before the fourth hard fork. Reported upstream by whiteblackman. | the genesis replay in `chain/headers` still passes; no hostile sample is kept |
| `keychain/src/keychain.rs` | A key path whose depth is larger than its length is refused. | A malformed identifier must be an error, not an index out of range. | keychain unit tests |
| `keychain/src/mnemonic.rs` | Words are compared without copying them; working buffers are zeroized. | The mnemonic is not left in freed memory by the conversion. | keychain unit tests |
| `keychain/src/types.rs` | `Identifier` deserialization returns an error instead of `unwrap()`. | Input from a file or a peer cannot panic the process. | `fly_identifier_safety_tests` in the same file |
| `store/src/lmdb.rs` | A full LMDB map is reported as its own error (`MapFull`). | The caller tells "disk structure full" from other failures; it never retries signing on it. | store unit tests |
| `Cargo.toml`, `p2p/src/build/build.rs` | `tor` is dropped from the workspace `exclude` list (the folder is not copied); the build script writes its one constant itself instead of calling the `built` crate. | An offline build without libgit2. | the build itself |
