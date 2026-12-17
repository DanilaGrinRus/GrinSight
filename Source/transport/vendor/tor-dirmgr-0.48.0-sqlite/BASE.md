# GrinSight local dependency · tor-dirmgr 0.48.0

[Registry archive](https://static.crates.io/crates/tor-dirmgr/tor-dirmgr-0.48.0.crate)

SHA-256 `86f7ac56b491b26a6f2b73f0f16fa7a0c66b507163e0f0ed850334b86169b326`

Upstream commit `7c038125baef924a4bf287429c192c5af606f79c`, directory `crates/tor-dirmgr`.

Allow libsqlite3-sys 0.39.1 with bundled SQLite through rusqlite. Keep Arti on the version used by the Snowflake patch.

Only the normalized Cargo.toml is changed. The file local.patch is the complete manifest change. Source and test data are unmodified. Standalone Cargo.lock, .gitignore and .gitattributes are excluded when present. License texts are copied from the project's sibling package `tor-chanmgr-0.48.0-snowflake`.

Use this directory through a workspace [patch.crates-io] entry. Review and retire the patch when the upstream dependency accepts this version.
