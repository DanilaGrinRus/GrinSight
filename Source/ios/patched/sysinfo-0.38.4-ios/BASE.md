# sysinfo 0.38.4 for iOS

Upstream: crates.io `sysinfo` 0.38.4 (Arti's `tor-memquota` asks for `^0.38.4`
with the `system` feature). Patch (`local.patch`, 1 file, +7): on iOS
`ProcessInner::open_files` answers `None`, because libproc's `proc_pidinfo`
is not in the iOS SDK and the crate did not build for `aarch64-apple-ios`.
The tests, benchmarks and examples of the package are left out,
with their sections in `Cargo.toml`; `src` and what it includes are whole.
Used only by the iOS packages (`Source/ios/Cargo.toml`, `[patch.crates-io]`).
