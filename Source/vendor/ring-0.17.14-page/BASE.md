# Base of the vendored ring

crates.io `ring` 0.17.14, archive SHA-256
`a4689e6c2294d81e88dc6261c768b63bc4fcdb852be6d1352498b114f61383b7`,
with `local.patch` applied (1 file, 5 added lines):

- `src/rand.rs`: `target_os = "emscripten"` joins the targets whose random
  source is `getrandom`; in the web wallet's module that asks the browser
  (`crypto.getRandomValues`).

`.cargo-ok` exists only here (left by Cargo when the archive was unpacked).

Check: `tools-audit/check-vendor-crate.sh ring-0.17.14-page <ring-0.17.14.crate>`
