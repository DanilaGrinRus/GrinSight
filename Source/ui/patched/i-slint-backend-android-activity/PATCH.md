# GrinSight's copy of `i-slint-backend-android-activity` 1.19.1

This folder is the crate `i-slint-backend-android-activity` 1.19.1 as
published on crates.io (Slint commit `5d235f5fbf237c74d18c1c6af4dd1821fe46acd0`,
path `internal/backends/android-activity`), with one change. The Android
interface is built with this copy instead of the one in `Source/vendor-crates`
(`[patch.crates-io]` in `Source/Cargo.toml`). The crate stays under its own
licence; GrinSight uses it under GPL-3.0-only (`LICENSES/`).

## What is changed, and why

One line of `java/SlintAndroidJavaHelper.java`, marked `GrinSight change`:
`imeOptions` also carries `IME_FLAG_NO_PERSONALIZED_LEARNING`.

The recovery words are typed into ordinary text fields. Slint can only ask the
keyboard for no suggestions, and that does not ask it not to learn. With the
flag, the keyboard is asked not to keep what is typed in its dictionary or
history. It is set for every field: messages, names and amounts of a wallet
are private too. The flag exists since Android 8 (API 26), the oldest version
the program runs on. It is a request: a keyboard can ignore it.

## When Slint is updated

Take the new version of the crate from the vendored set, make the same
change, keep this file, and update the version here and in
`Source/Cargo.lock` (the package has no `source` and no `checksum` there: it
is a path). `Source/tools-audit/test-android-privacy.py` checks the line.

Nothing else in this folder differs from the published crate. The crate's own
`.cargo-checksum.json` and `Cargo.lock` are left out: a path crate has no use
for them.
