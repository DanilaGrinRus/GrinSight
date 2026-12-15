# GrinSight local dependency · nostr-relay-pool 0.44.3

[Registry archive](https://static.crates.io/crates/nostr-relay-pool/nostr-relay-pool-0.44.3.crate)

SHA-256 `c85c54d6ca9aae4ae2bf19a7663ba9db5f45f783f1d24aff55f006386b8b99a1`

Upstream commit `eac2a5af540374af2940ddb932c76d0e00b0bf99`, directory `crates/nostr-relay-pool`.

The path patch removes logging of sensitive information. Its LRU requirement is pinned to 0.18.5 with default features disabled. The companion path patch for nostr-database must agree with this version.

The file local.patch describes the changes to the published manifest and Rust files. The MIT license and Cargo's original registry file list are additional files. That registry list describes the base archive, so do not use it to verify the patched local sources. Compare against the archive plus patch and review the complete source tree.

Before replacing the pool, repeat the privacy, delivery, deduplication and restart tests.
