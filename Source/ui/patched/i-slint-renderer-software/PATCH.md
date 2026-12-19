# GrinSight's copy of `i-slint-renderer-software` 1.19.1

This folder is the crate `i-slint-renderer-software` 1.19.1 as published on
crates.io (Slint commit `5d235f5fbf237c74d18c1c6af4dd1821fe46acd0`, path
`internal/renderers/software`), with two changes. The interface is built with
this copy instead of the one in `Source/vendor-crates`
(`[patch.crates-io]` in `Source/Cargo.toml`). The crate stays under its own
licence; GrinSight uses it under GPL-3.0-only (`LICENSES/`).

## What is changed, and why

Both changes are in `fonts/vectorfont.rs` and are marked `GrinSight change`.

1. `SUBPIXEL_BIN_COUNT` is 1 instead of 4: a glyph is drawn at a whole pixel.
2. The glyph scaler is built with `.hint(true)`: outlines are fitted to the
   pixel grid where the font carries hints.

The software renderer draws the wallet's window on Windows, Linux and macOS.
As published it places every glyph at a quarter of a pixel and fits nothing
to the grid. A stem of semibold text at 13-15 px is about a pixel and a half
wide; it then falls across two columns, one full and one pale, and the
letters look doubled (buttons, the names in the list of payments). With the
two changes the stems are sharper. The price: spacing between letters may be
off by up to half a pixel. Lines keep their width: layout is not touched.

The comparison that was shown to the owner on 03.12.2026 (now / whole pixel /
whole pixel and hints) was made with the same two changes.

## When Slint is updated

Take the new version of the crate from the vendored set, make the same two
changes, keep this file, and update the version here, in
`Source/Cargo.toml` and in `ui/app/Cargo.lock` (the package has no `source`
and no `checksum` there: it is a path). Then draw the screens again
(`fly-ui --snapshot`) and look at the semibold text.

Nothing else in this folder differs from the published crate. The crate's own
`.cargo-checksum.json` and `Cargo.lock` are left out: a path crate has no use
for them.
