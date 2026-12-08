# Local changes to the vendored Grin (5.5.2)

This copy of the Grin node crates is used by the chain program `fly-chain`.
When the copy is replaced by a newer Grin, each change below has to be
carried over or shown to be no longer needed, and its test run again.

The list was started with 0.5.2B. Changes made before that are named from
the history of this repository, not from a full comparison with upstream.

| Where | What | Why | Test |
|---|---|---|---|
| `p2p/src/peer.rs` (`send_transaction`, `TrackingAdapter::transaction_received`) | Kernels of a transaction are read with `first()`; nothing is indexed before the transaction is validated. | A message from a peer is not trusted to have the shape of a valid transaction. | `chain/fly-chain/tests/post.rs`: `an_unusable_transaction_from_a_node_keeps_its_connection` (`--features test-net`) |
| `p2p/src/handshake.rs` | Through a local proxy (Tor) the user agent is `MW/Grin 5.5.2 GrinSight/<version>`; directly it is the plain `MW/Grin 5.5.2`. | Nodes can tell GrinSight clients apart without an address being tied to a GrinSight wallet. | `chain/fly-chain` tests of the handshake; the version is kept equal to the window's by a test in `ui/app` |
| `p2p/src/handshake.rs`, `p2p/src/peer.rs` | A connection can be made over a stream the caller opened (the selected route: direct or Tor). | The wallet's chain traffic follows the connection the user chose. | `chain/fly-chain/tests` (route and Tor tests) |
| `p2p/src/header_proof.rs`, `p2p/src/protocol.rs`, `p2p/src/msg.rs` | Header proofs: `GetHeaderProofs` / `HeaderProofs` messages and `HEADER_PROOF_HIST` (after mimblewimble/grin#3963). | Optional proofs of historical headers; the wallet does not rely on them. | unit tests in `p2p/src/header_proof.rs` and `p2p/src/protocol.rs` |
| `p2p/Cargo.toml`, `p2p/src/conn.rs`, `core/fuzz/.gitignore` | Small build and connection adjustments made with 0.4.4. | See the 0.4.4 commit. | — |
