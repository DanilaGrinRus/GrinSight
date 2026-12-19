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

The software renderer draws the headless snapshots and software-rendered
windows. The Android build explicitly selects it. The standard Windows
window uses the FemtoVG OpenGL renderer. This patch only changes the
software path.

At 13–15 px, a semibold stem can straddle two pixel columns. Whole-pixel
placement and hinting sharpen those stems. Glyph spacing can shift by up
to half a pixel while line layout stays unchanged.

## Windows baseline check

Slint 1.19.1 includes pixel alignment in the FemtoVG renderer's
`itemrenderer.rs`, in `draw_glyph_run`, for half-pixel glyph placement
(femtovg/femtovg#426). Verify this on a running Windows window with the
default renderer. The software-only `--snapshot` output cannot exercise it.

At each of 100%, 125%, 150% and 200% display scale, inspect the baseline
in all three button sizes, including “Отправить”, “Получить” and
“Новая группа”, and in payment feed rows. Repeat at several adjacent
physical window widths one pixel apart. Record the renderer, scale,
widths and observed result. A pass requires consistent letter alignment
throughout a line, including when the width changes by one pixel.

The comparison that was shown to the owner on 03.12.2026 (now / whole pixel /
whole pixel and hints) was made with the same two changes.

## When Slint is updated

Take the new version of the crate from the vendored set, make the same two
changes, keep this file, and update the version here, in
`Source/Cargo.toml` and in `Source/Cargo.lock` (the package has no `source`
and no `checksum` there: it is a path). Then draw the screens again
(`fly-ui --snapshot`) and look at the semibold text.

Nothing else in this folder differs from the published crate. The crate's own
`.cargo-checksum.json` and `Cargo.lock` are left out: a path crate has no use
for them.
