#!/bin/bash
# GrinSight for macOS: builds the wallet and its selected helpers for the
# architectures supported by this release, makes GrinSight.app and a .dmg in
# dist-macos/, and runs the interface scenario against the built programs.
# Runs on any Mac with Rust (rustup) and Xcode's command line tools, and on
# GitHub's macOS machines (.github/workflows/build-macos.yml). The bundle is
# ad-hoc signed and verified locally. Developer ID and notarization are separate.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")" && pwd)
cd "$ROOT"
TOOLCHAIN=${TOOLCHAIN:-1.100.1}
OUT="$ROOT/dist-macos"
STAMP=$(date +%Y%m%d-%H%M)
VER=$(awk -v field=display -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs")
mac_target=$(awk -v field=mac -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs")
targets=(aarch64-apple-darwin)
archs=(arm64)
if [[ "$mac_target" == macos-universal ]]; then
  targets+=(x86_64-apple-darwin)
  archs+=(x86_64)
fi
if [[ -n "${TARGETS:-}" && "$TARGETS" != "${targets[*]}" ]]; then
  echo "This release requires ${targets[*]}." >&2; exit 2
fi
numeric_version=$(awk -v field=numeric -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs")
bundle_version=$(awk -v field=bundle -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs")
with_exchange=${GRINSIGHT_WITH_EXCHANGE:-0}
case "$with_exchange" in 0|1) ;; *) echo 'GRINSIGHT_WITH_EXCHANGE must be 0 or 1' >&2; exit 2;; esac
host_features=()
[[ -z "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]] || host_features+=(release-package)
[[ "$with_exchange" == 0 ]] || host_features+=(exchange-orkoswap)
host_flags=()
if (("${#host_features[@]}")); then host_flags+=(--features "$(IFS=,; printf '%s' "${host_features[*]}")"); fi
[[ $(uname -s) == Darwin ]] || { echo "Requires macOS, Xcode command line tools, codesign and hdiutil."; exit 2; }
say() { echo "$(date +%H:%M:%S) $*"; }
if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
  python3 "$ROOT/tools-release/build-record.py" begin --allow-registry
fi

rustup toolchain install "$TOOLCHAIN" --profile minimal >/dev/null
for t in "${targets[@]}"; do rustup target add --toolchain "$TOOLCHAIN" "$t" >/dev/null; done
export RUSTUP_TOOLCHAIN=$TOOLCHAIN

# The offline sets are used where they are in the tree; a configuration whose
# set is missing (a checkout without the vendored crates) is moved aside for
# this build only, and the crates come from crates.io at the versions of the
# lock files.
disabled_cfgs=()
restore_configs() {
  ((${#disabled_cfgs[@]})) || return 0
  for cfg in "${disabled_cfgs[@]}"; do mv "$cfg.offline-set-missing" "$cfg"; done
}
trap restore_configs EXIT
for cfg in .cargo/config.toml ui/.cargo/config.toml transport/*/.cargo/config.toml transport/.cargo/config.toml; do
  [ -f "$cfg" ] || continue
  # Transport children enable offline mode but inherit their directory.
  # Inspect all children before moving the shared file.
  source_cfg=$cfg
  if [[ "$cfg" == transport/*/.cargo/config.toml ]] && grep -q '^replace-with *= *"nostr-vendored-sources"' "$cfg"; then
    source_cfg=transport/.cargo/config.toml
  fi
  dir=$(sed -n 's/^directory *= *"\(.*\)"/\1/p' "$source_cfg" | head -1)
  base=$(dirname "$(dirname "$source_cfg")")
  if [ -n "$dir" ] && [ ! -d "$base/$dir" ]; then
    [ ! -e "$cfg.offline-set-missing" ] || { say "leftover backup at $cfg.offline-set-missing"; exit 1; }
    say "no $base/$dir: $cfg set aside for this build"
    mv "$cfg" "$cfg.offline-set-missing"
    disabled_cfgs+=("$cfg")
  fi
done

export CARGO_TARGET_DIR="$ROOT/target-macos"
path_check="$ROOT/tools-release/build-paths.py"
CARGO_ENCODED_RUSTFLAGS=$(python3 "$path_check" encoded "$CARGO_TARGET_DIR")
export CARGO_ENCODED_RUSTFLAGS
build() { local what=$1 dir=$2 t=$3; shift 3; local s=$SECONDS kind=core jobs
  if [[ $what == ui ]]; then kind=ui; fi
  jobs=$(python3 "$ROOT/tools-release/build-jobs.py" "$kind")
  (cd "$dir" && cargo build --jobs "$jobs" --timings --release --locked -q --target "$t" "$@"); say "$what $t built in $((SECONDS - s)) s"; }
for t in "${targets[@]}"; do
  build host paycore/host "$t" --bin fly-paycore-host "${host_flags[@]}"
  build chain chain/fly-chain "$t"
  build mailbox transport/mailbox-nostr "$t" --bin fly-mailbox
  build board transport/board-nostr "$t" --bin fly-board
  if [[ "$with_exchange" == 1 ]]; then build exchange transport/exchange-orkoswap "$t" --bin fly-exchange; fi
  build onion onion "$t" --bin fly-onion
  build ui ui/app "$t" --features qa-tools --bin fly-ui
  cp "$CARGO_TARGET_DIR/$t/release/fly-ui" "$CARGO_TARGET_DIR/$t/release/qa-ui"
  build ui ui/app "$t" --bin fly-ui
  python3 "$ROOT/ui/app/layout/stages/check.py" --dep-info "$CARGO_TARGET_DIR/$t/release/fly-ui.d"
done

rm -rf "$OUT" && mkdir -p "$OUT"
APP="$OUT/GrinSight.app"
mkdir -p "$APP/Contents/MacOS/bin" "$APP/Contents/Resources"
universal() { # name, destination
  local parts=()
  for t in "${targets[@]}"; do parts+=("$CARGO_TARGET_DIR/$t/release/$1"); done
  if (( ${#parts[@]} == 1 )); then cp "${parts[0]}" "$2"; else lipo -create "${parts[@]}" -output "$2"; fi
  chmod 755 "$2"
}
MACOS="$APP/Contents/MacOS"
universal fly-ui "$MACOS/grinsight"
universal fly-paycore-host "$MACOS/bin/grinsight-host"
universal fly-chain "$MACOS/bin/grinsight-chain"
universal fly-mailbox "$MACOS/bin/grinsight-mailbox"
universal fly-board "$MACOS/bin/grinsight-board"
if [[ "$with_exchange" == 1 ]]; then universal fly-exchange "$MACOS/bin/grinsight-exchange"; fi
universal fly-onion "$MACOS/bin/grinsight-onion"
# The symbol tables are not needed to run a program: cut them from our own programs, as
# build-linux.sh does. The pinned lyrebird is staged after this and stays as it came.
strip "$MACOS/grinsight" "$MACOS/bin/"*
bash "$ROOT/tools-release/macos-lyrebird.sh" "$APP" "${archs[@]}"

# the icon, from the app's own picture
ICONSET="$OUT/icon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 64 128 256 512; do
  sips -z $s $s "$ROOT/dist-files/grinsight-icon-source.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2)); sips -z $d $d "$ROOT/dist-files/grinsight-icon-source.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/GrinSight.icns"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>GrinSight</string>
  <key>CFBundleDisplayName</key><string>GrinSight</string>
  <key>CFBundleIdentifier</key><string>org.grinsight.fly</string>
  <key>CFBundleVersion</key><string>${bundle_version}</string>
  <key>CFBundleShortVersionString</key><string>${numeric_version}</string>
  <key>GrinSightRelease</key><string>${VER}</string>
  <key>CFBundleExecutable</key><string>grinsight</string>
  <key>CFBundleIconFile</key><string>GrinSight</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$APP/Contents/Info.plist") == "$bundle_version" ]]
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist") == "$numeric_version" ]]
cp "$ROOT/dist-files/LICENSE-GPL-3.0.txt" "$APP/Contents/Resources/"
for font in Onest Inter DejaVu WalletCJK; do
  cp "$ROOT/ui/app/fonts/LICENSE-$font.txt" "$APP/Contents/Resources/"
done

python3 "$path_check" check "$CARGO_TARGET_DIR" "$MACOS/grinsight" "$MACOS/bin/"*

# ad-hoc signatures (no identity): macOS on Apple silicon runs nothing without one
for b in "$MACOS/bin/"* "$MACOS/grinsight"; do codesign --force -s - "$b"; done
codesign --force -s - "$APP"
lipo -info "$MACOS/grinsight"

say "scenario against the packed programs"
T=$(mktemp -d)
"$MACOS/grinsight" --check-install
universal qa-ui "$T/qa-ui"
codesign --force -s - "$T/qa-ui"
if "$T/qa-ui" --scenario "$T/out" --host "$MACOS/bin/grinsight-host" --profile "$T/p" --guard-dir "$T/g"; then
  say "scenario: passed"
else
  say "scenario: FAILED"; tail -5 "$T/out/scenario.log" 2>/dev/null || true; exit 1
fi
cp "$T/out/scenario.log" "$OUT/scenario.log"
rm -rf "$T"

codesign --verify --deep --strict "$APP"
python3 "$ROOT/tools-release/check-webtunnel.py" "$MACOS/bin/lyrebird"
for program in "$MACOS/grinsight" "$MACOS/bin/"*; do
  lipo "$program" -verify_arch "${archs[@]}"
  [[ $(lipo -archs "$program" | wc -w) -eq ${#archs[@]} ]] || { say "Unexpected architecture count: $program"; exit 1; }
done
# Without the release tree the host uses the test board, whose key is public:
# the image says so in its name and never carries the name of a release.
package_mark=
[[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]] || package_mark=-testboard
DMG="$OUT/GrinSight-$VER$package_mark-$mac_target.dmg"
mkdir "$OUT/image"
ditto "$APP" "$OUT/image/GrinSight.app"
hdiutil create -quiet -volname GrinSight -srcfolder "$OUT/image" -ov -format UDZO "$DMG"
hdiutil verify "$DMG"
mountpoint=$(mktemp -d)
hdiutil attach "$DMG" -readonly -nobrowse -mountpoint "$mountpoint"
if ! codesign --verify --deep --strict "$mountpoint/GrinSight.app" || ! diff -qr "$APP" "$mountpoint/GrinSight.app"; then
  hdiutil detach "$mountpoint"; rmdir "$mountpoint"; exit 1
fi
hdiutil detach "$mountpoint"
rmdir "$mountpoint"
(cd "$OUT" && shasum -a 256 "$(basename "$DMG")" > SHA256SUMS.txt && cat SHA256SUMS.txt)
if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
  restore_configs
  disabled_cfgs=()
  python3 "$ROOT/tools-release/build-record.py" record "$VER" "$mac_target" "$DMG"
fi
say "done: $DMG"
