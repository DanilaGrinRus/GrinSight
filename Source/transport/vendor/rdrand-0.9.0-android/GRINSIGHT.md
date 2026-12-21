# Android ARM64 compatibility

This directory contains the library source, manifest, benchmark, README and
license from rdrand 0.9.0. The crates.io package SHA-256 is
`84448986e59427c795b929d8dbe12d176275c7d0887ee48098c35b7206f51bae`.

Only `has_rand()` in `src/lib.rs` differs. On Android ARM64 the OS may
provide ARM translation without emulating the feature register read
`mrs ID_AA64ISAR0_EL1`. This caused SIGILL during Arti onion service
publication on the Google APIs x86_64 emulator running the arm64 APK.
Use Rust's runtime feature detection on this target. Keep the RNDR path
for CPUs reporting support and retain the existing handling of unavailable
hardware. Enabling the upstream std feature alone does not change the
Android branch in 0.9.0.

For regression testing, install the arm64 XT APK on an x86_64 emulator,
publish the wallet address, disable Tor and enable it again. Wait for the
onion service to accept requests, test in both directions and repeat after
restart. Check the Android crash buffer for libfly_onion.so.
