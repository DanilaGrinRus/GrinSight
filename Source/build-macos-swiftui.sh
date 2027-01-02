#!/bin/bash
# GrinSight for macOS with the SwiftUI window (ADR-073): builds the wallet's
# programs and the window for the processor of this Mac (Apple silicon or
# Intel, one package each), runs the tests of the window
# against the packed programs, and makes GrinSight.app and a .dmg in
# dist-macos/. The bundle is ad-hoc signed; Developer ID and notarization are separate.
# `build-macos-swiftui.sh window` stops after the window itself is compiled and
# its own tests have passed: minutes instead of the whole release build.
# Requires pre-staged inputs, Rust and Xcode 26 (Swift 6.2).
set -euo pipefail
ROOT=$(cd "$(dirname "$0")" && pwd -P)
cd "$ROOT"
stage=${1:-all}
case "$stage" in all|window|look) ;; *) echo "Usage: $0 [window|look]" >&2; exit 2;; esac
[[ $(uname -s) == Darwin ]] || { echo "Requires macOS." >&2; exit 2; }
arch=$(uname -m)
say() { echo "$(date +%H:%M:%S) $*"; }
TOOLCHAIN=${TOOLCHAIN:-1.100.1}
OUT="$ROOT/dist-macos"
version() { awk -v field="$1" -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs"; }
VER=$(version display)
mac_target=$(version mac)
[[ "$mac_target" == macos-arm64 ]] || { echo "This window does not make $mac_target." >&2; exit 2; }
# the oldest system is also in apple/Package.swift
# the tests run the packed programs, so each package is made on its own processor
case "$arch" in
  arm64) target=aarch64-apple-darwin; MINIMUM=26.0 ;;
  x86_64) target=x86_64-apple-darwin; mac_target=macos-x64; MINIMUM=15.0 ;;
  *) echo "Unknown processor: $arch" >&2; exit 2 ;;
esac
with_exchange=${GRINSIGHT_WITH_EXCHANGE:-0}
case "$with_exchange" in 0|1) ;; *) echo 'GRINSIGHT_WITH_EXCHANGE must be 0 or 1' >&2; exit 2;; esac
host_features=
[[ -z "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]] || host_features=release-package
[[ "$with_exchange" == 0 ]] || host_features=${host_features:+$host_features,}exchange-orkoswap
if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
  python3 "$ROOT/tools-release/build-record.py" begin
fi

say "sources of the window"
python3 "$ROOT/apple/scripts/check_swift.py"
export CARGO_TARGET_DIR="$ROOT/target-macos"
WORDS="$CARGO_TARGET_DIR/words"
rm -rf "$WORDS" && mkdir -p "$WORDS/out"
python3 "$ROOT/apple/scripts/strings.py" build "$WORDS/Localizable.xcstrings"
xcrun xcstringstool compile --output-directory "$WORDS/out" "$WORDS/Localizable.xcstrings"

export RUSTUP_TOOLCHAIN=$TOOLCHAIN RUSTUP_AUTO_INSTALL=0 CARGO_NET_OFFLINE=true
export MACOSX_DEPLOYMENT_TARGET=$MINIMUM
[[ -d vendor-crates ]] || { say "Prepare the locked Cargo registry first"; exit 1; }
export GRINSIGHT_TOR_BUNDLE_DIR="${GRINSIGHT_TOR_BUNDLE_DIR:-$HOME/.cache/grinsight/tor}"
[[ -d $GRINSIGHT_TOR_BUNDLE_DIR ]] || { say "Missing Tor Expert Bundle cache"; exit 1; }
path_check="$ROOT/tools-release/build-paths.py"
CARGO_ENCODED_RUSTFLAGS=$(python3 "$path_check" encoded "$CARGO_TARGET_DIR")
export CARGO_ENCODED_RUSTFLAGS
build() { local what=$1 dir=$2; shift 2; local s=$SECONDS jobs
  jobs=$(python3 "$ROOT/tools-release/build-jobs.py" core)
  (cd "$dir" && cargo build --offline --jobs "$jobs" --release --locked -q --target "$target" "$@"); say "$what built in $((SECONDS - s)) s"; }

# the library inside the window: the display rules, no host, no network, no Slint
linked=$(cargo tree --offline --locked -p grinsight-core-ffi --edges normal --prefix none --target "$target" | awk '{print $1}' | sort -u)
for name in $linked; do
  case "$name" in
    slint|slint-*|i-slint-*|skia-*|winit|fly-paycore-host|fly-paycore-wallet|fly-chain|fly-mailbox*|fly-onion|fly-board*|tor-*|arti*|nostr*|reqwest|hyper|tokio|rustls|quinn)
      say "The library of the window must not contain $name"; exit 1;;
  esac
done

build rules apple/core-ffi
s=$SECONDS
(cd apple/core-ffi && cargo test --offline --jobs "$(python3 "$ROOT/tools-release/build-jobs.py" core)" --locked -q --target "$target" --lib)
say "the rules passed their tests in $((SECONDS - s)) s"
RELEASE="$CARGO_TARGET_DIR/$target/release"
swift_package() { # build|test, configuration
  xcrun swift "$1" -c "$2" --package-path "$ROOT/apple" --scratch-path "$CARGO_TARGET_DIR/swift-$2" --arch "$arch" \
    -Xswiftc -warnings-as-errors -Xswiftc -file-prefix-map -Xswiftc "$ROOT=/build/grinsight" \
    -Xlinker "$RELEASE/libgrinsight_core_ffi.a"
}
# SwiftPM does not see that the library given to the linker has changed: what an
# earlier run linked would be packed with its old rules
rm -rf "$CARGO_TARGET_DIR/swift-debug" "$CARGO_TARGET_DIR/swift-release"
LOG="$CARGO_TARGET_DIR/swift-window.log"
: > "$LOG"
say "window: $(xcrun swift --version 2>/dev/null | head -1)"
# tests that need the wallet are skipped here and run at the end
swift_package test debug 2>&1 | tee -a "$LOG"
# `look`: only what the pictures of the window are taken with
if [[ "$stage" == look ]]; then say "the window is compiled for a look"; exit 0; fi
swift_package build release 2>&1 | tee -a "$LOG"
WINDOW="$CARGO_TARGET_DIR/swift-release/$arch-apple-macosx/release/GrinSight"
[[ -f "$WINDOW" ]] || { say "The window was not built"; exit 1; }
if [[ "$stage" == window ]]; then say "the window is compiled"; exit 0; fi

if [[ -n "$host_features" ]]; then
  build host paycore/host --bin fly-paycore-host --features "$host_features"
else
  build host paycore/host --bin fly-paycore-host
fi
build chain chain/fly-chain
build mailbox transport/mailbox-nostr --bin fly-mailbox
build board transport/board-nostr --bin fly-board
if [[ "$with_exchange" == 1 ]]; then build exchange transport/exchange-orkoswap --bin fly-exchange; fi
build onion onion --bin fly-onion
rm -rf "$OUT" && mkdir -p "$OUT"
APP="$OUT/GrinSight.app"
MACOS="$APP/Contents/MacOS"
RESOURCES="$APP/Contents/Resources"
mkdir -p "$MACOS/bin" "$RESOURCES"
pack() { install -m 755 "$1" "$2"; }
pack "$WINDOW" "$MACOS/grinsight"
pack "$RELEASE/fly-paycore-host" "$MACOS/bin/grinsight-host"
pack "$RELEASE/fly-chain" "$MACOS/bin/grinsight-chain"
pack "$RELEASE/fly-mailbox" "$MACOS/bin/grinsight-mailbox"
pack "$RELEASE/fly-board" "$MACOS/bin/grinsight-board"
if [[ "$with_exchange" == 1 ]]; then pack "$RELEASE/fly-exchange" "$MACOS/bin/grinsight-exchange"; fi
pack "$RELEASE/fly-onion" "$MACOS/bin/grinsight-onion"
strip "$MACOS/grinsight" "$MACOS/bin/"*
bash "$ROOT/tools-release/macos-lyrebird.sh" "$APP" "$arch"

cp -R "$WORDS/out/"*.lproj "$RESOURCES/"
for language in ru de fr zh-Hans ko ja tr es; do
  [[ -s "$RESOURCES/$language.lproj/Localizable.strings" ]] || { say "No words for $language"; exit 1; }
done
mkdir -p "$RESOURCES/en.lproj"

ICONSET="$OUT/icon.iconset"
mkdir -p "$ICONSET"
for s in 16 32 64 128 256 512; do
  sips -z $s $s "$ROOT/dist-files/grinsight-icon-source.png" --out "$ICONSET/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2)); sips -z $d $d "$ROOT/dist-files/grinsight-icon-source.png" --out "$ICONSET/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET" -o "$RESOURCES/GrinSight.icns"
cp "$ROOT/ui/app/images/bear-hood.png" "$RESOURCES/bear-hood.png"
rm -rf "$ICONSET"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>GrinSight</string>
  <key>CFBundleDisplayName</key><string>GrinSight</string>
  <key>CFBundleIdentifier</key><string>org.grinsight.fly</string>
  <key>CFBundleVersion</key><string>$(version bundle)</string>
  <key>CFBundleShortVersionString</key><string>$(version numeric)</string>
  <key>GrinSightRelease</key><string>${VER}</string>
  <key>CFBundleExecutable</key><string>grinsight</string>
  <key>CFBundleIconFile</key><string>GrinSight</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>LSMinimumSystemVersion</key><string>${MINIMUM}</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
plutil -lint -s "$APP/Contents/Info.plist"
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' "$APP/Contents/Info.plist") == "$(version bundle)" ]]
[[ $(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP/Contents/Info.plist") == "$(version numeric)" ]]
cp "$ROOT/../LICENSE" "$RESOURCES/LICENSE.txt"
cp "$ROOT/dist-files/LICENSE-GPL-3.0.txt" "$RESOURCES/"

python3 "$path_check" check "$CARGO_TARGET_DIR" "$MACOS/grinsight" "$MACOS/bin/"*
# one window in one package, and no network library linked to it
# (counted, not `grep -q`: with pipefail an early match would look like none)
slint=$(strings - "$MACOS/grinsight" | grep -Eic 'i-slint|slint::|skia' || true)
[[ "$slint" == 0 ]] || { say "Slint is in the SwiftUI window"; exit 1; }
network=$(otool -L "$MACOS/grinsight" | grep -Ec '/(WebKit|Network|CFNetwork)\.framework/' || true)
[[ "$network" == 0 ]] || { say "The window links a network library"; exit 1; }

for b in "$MACOS/bin/"* "$MACOS/grinsight"; do codesign --force -s - "$b"; done
codesign --force -s - "$APP"

say "the window against the packed programs"
"$MACOS/grinsight" --check-install
GRINSIGHT_TEST_PROGRAMS="$MACOS/bin" swift_package test debug 2>&1 | tee "$OUT/swift-tests.log"
if grep -Eq '[0-9]+ tests? skipped' "$OUT/swift-tests.log"; then say "A test against the real wallet was skipped"; exit 1; fi

codesign --verify --deep --strict "$APP"
python3 "$ROOT/tools-release/check-webtunnel.py" "$MACOS/bin/lyrebird"
for program in "$MACOS/grinsight" "$MACOS/bin/"*; do
  lipo "$program" -verify_arch "$arch"
  oldest=$(vtool -show-build "$program" | awk '$1 == "minos" || $1 == "version" { print $2; exit }')
  [[ "$(printf '%s\n' "$oldest" "$MINIMUM" | sort -V | tail -1)" == "$MINIMUM" ]] || { say "$program needs macOS $oldest"; exit 1; }
  [[ $(lipo -archs "$program" | wc -w) -eq 1 ]] || { say "Unexpected architecture count: $program"; exit 1; }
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
  python3 "$ROOT/tools-release/build-record.py" record "$VER" "$mac_target" "$DMG"
fi
say "done: $DMG"
