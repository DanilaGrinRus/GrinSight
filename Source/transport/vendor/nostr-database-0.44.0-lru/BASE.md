# GrinSight local dependency · nostr-database 0.44.0

[Registry archive](https://static.crates.io/crates/nostr-database/nostr-database-0.44.0.crate)

SHA-256 `7462c9d8ae5ef6a28d66a192d399ad2530f1f2130b13186296dbb11bdef5b3d1`

Upstream commit `c1a24383cd361a408fc53eeac7c1708a3b589194`, directory `database/nostr-database`.

Use the same fixed LRU cache as the local relay pool. Keep default features disabled.

Only the normalized Cargo.toml is changed. The file local.patch is the complete manifest change. Source and test data are unmodified. Standalone Cargo.lock, .gitignore and .gitattributes are excluded when present. License texts are copied from the project's sibling package `nostr-relay-pool-0.44.3-privacy`.

Use this directory through a workspace [patch.crates-io] entry. Review and retire the patch when the upstream dependency accepts this version.
