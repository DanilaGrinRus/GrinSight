#!/bin/bash
# GrinSight for iPhone (ADR-073, ADR-074): the wallet, its helpers and the
# rules of the window as one static library, and the SwiftUI window around it.
#
#   build-ios.sh simulator   the tests of the window against the real wallet, the
#                            app in a simulator, pictures of it
#   build-ios.sh walk        after it: a throwaway Testnet wallet, every page
#   build-ios.sh device      the app for an iPhone, not signed, as an .ipa
#
# Everything it makes lies in ios/build. Nothing is signed with an identity:
# who publishes the app signs it. Requires pre-staged Cargo sources, Rust with the
# iOS targets, Xcode 26 and XcodeGen.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")" && pwd -P)
cd "$ROOT"
stage=${1:-}
case "$stage" in simulator|walk) target=aarch64-apple-ios-sim;; device) target=aarch64-apple-ios;; *) echo "Usage: $0 simulator|walk|device" >&2; exit 2;; esac
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || { echo "Requires macOS on Apple silicon." >&2; exit 2; }
say() { echo "$(date +%H:%M:%S) $*"; }
MINIMUM=26.0 # also in ios/xcode/project.yml
BUNDLE=org.grinsight.fly
BUILD="$ROOT/ios/build"
MADE="$BUILD/generated"
OUT="$BUILD/dist"
LOG="$BUILD/log"
mkdir -p "$MADE" "$OUT" "$LOG"
version() { awk -v field="$1" -f "$ROOT/package-version.awk" "$ROOT/ui/app/src/lib.rs"; }
VER=$(version display)

simulator() { # the newest iPhone of the newest system
  xcrun simctl list devices available -j | python3 -c '
import json, re, sys
found = [(tuple(map(int, re.findall(r"\d+", system.rsplit("iOS-", 1)[1]))), device["udid"])
         for system, devices in json.load(sys.stdin)["devices"].items() if "iOS-" in system
         for device in devices if device["name"].startswith("iPhone")]
print(max(found, key=lambda one: one[0])[1])'
}
xcode() { # name of the log, then the words for xcodebuild
  local name=$1; shift
  xcrun xcodebuild -project "$ROOT/ios/xcode/GrinSight.xcodeproj" -derivedDataPath "$BUILD/xcode" ARCHS=arm64 ONLY_ACTIVE_ARCH=NO "$@" 2>&1 | tee "$LOG/$name.log"
}
# in a simulator the Keychain answers only a program that has some signature
local_signature=(CODE_SIGN_IDENTITY=- CODE_SIGNING_ALLOWED=YES CODE_SIGNING_REQUIRED=NO)

if [[ "$stage" == walk ]]; then
  device=$(simulator)
  rm -rf "$BUILD/walk.xcresult" "$OUT/pictures"
  code=0
  xcode walk test -scheme GrinSightWalk -destination "id=$device" -resultBundlePath "$BUILD/walk.xcresult" "${local_signature[@]}" || code=$?
  # the pictures up to the failed step say what went wrong
  xcrun xcresulttool export attachments --path "$BUILD/walk.xcresult" --output-path "$OUT/pictures" || true
  exit "$code"
fi

if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then python3 "$ROOT/tools-release/build-record.py" begin; fi

say "sources of the window"
python3 "$ROOT/apple/scripts/check_swift.py"
rm -rf "$MADE/words" && mkdir -p "$MADE/words"
python3 "$ROOT/apple/scripts/strings.py" build "$MADE/Localizable.xcstrings"
xcrun xcstringstool compile --output-directory "$MADE/words" "$MADE/Localizable.xcstrings"
for language in ru de fr zh-Hans ko ja tr es; do
  [[ -s "$MADE/words/$language.lproj/Localizable.strings" ]] || { say "No words for $language"; exit 1; }
  plutil -lint -s "$ROOT/ios/xcode/words/$language.lproj/InfoPlist.strings"
done

say "the Swift of the window, before the half hour of the library"
sdk=iphoneos triple=arm64-apple-ios$MINIMUM
[[ "$stage" == device ]] || { sdk=iphonesimulator triple=$triple-simulator; }
rm -rf "$BUILD/look" && mkdir -p "$BUILD/look"
swift_look() { # module, the words of the compiler, files
  local module=$1; shift
  xcrun --sdk "$sdk" swiftc -swift-version 6 -strict-concurrency=complete -warnings-as-errors -target "$triple" -parse-as-library \
    -module-name "$module" -I "$ROOT/apple/core-ffi/include" -I "$ROOT/ios/ffi/include" -I "$BUILD/look" "$@" 2>&1 | tee "$LOG/look-$module.log"
}
swift_look GrinSightKit -emit-module -emit-module-path "$BUILD/look/GrinSightKit.swiftmodule" apple/GrinSightKit/Sources/*.swift
window=()
for file in apple/App/Shared/*.swift apple/App/iOS/*.swift; do [[ "$file" == */ExchangeViews.swift ]] || window+=("$file"); done
swift_look GrinSight -typecheck -import-objc-header apple/App/iOS/NetworkPath.h "${window[@]}"

export RUSTUP_TOOLCHAIN=${TOOLCHAIN:-1.100.1} RUSTUP_AUTO_INSTALL=0 CARGO_NET_OFFLINE=true
export IPHONEOS_DEPLOYMENT_TARGET=$MINIMUM CARGO_TARGET_DIR="$BUILD/cargo"
[[ -d vendor-crates ]] || { say "Prepare the locked Cargo registry first"; exit 1; }
path_check="$ROOT/tools-release/build-paths.py"
CARGO_ENCODED_RUSTFLAGS=$(python3 "$path_check" encoded "$CARGO_TARGET_DIR")
export CARGO_ENCODED_RUSTFLAGS
features=()
[[ -z "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]] || features=(--features release-package)

say "what the library is made of"
linked=$(cd ios && cargo tree --offline --locked -p grinsight-ios --edges normal --prefix none --target "$target" | awk '{print $1}' | sort -u)
for name in fly-paycore-host fly-chain fly-mailbox-nostr fly-board-nostr fly-onion grinsight-core-ffi; do
  grep -Fxq "$name" <<< "$linked" || { say "The library has no $name"; exit 1; }
done
for name in $linked; do
  case "$name" in
    *orkoswap*|fly-paycore-exchange-pipe|slint|slint-*|i-slint-*|skia-*|winit) say "The library must not contain $name"; exit 1;;
  esac
done

say "the wallet for $target"
seconds=$SECONDS
(cd ios && cargo rustc --offline --locked --release --jobs "$(python3 "$ROOT/tools-release/build-jobs.py" core)" --target "$target" \
  -p grinsight-ios --lib --crate-type staticlib ${features[@]+"${features[@]}"} -- --print native-static-libs) 2>&1 | tee "$LOG/cargo.log"
say "built in $((SECONDS - seconds)) s"
library="$CARGO_TARGET_DIR/$target/release/libgrinsight_ios.a"
[[ -s "$library" ]] || { say "No library"; exit 1; }
# what the library wants from the system, in the words of the compiler itself
system=$(sed -n 's/^note: native-static-libs: //p' "$LOG/cargo.log" | tail -1)
[[ -n "$system" ]] || { say "The compiler did not say what to link"; exit 1; }
cat > "$MADE/wallet.xcconfig" <<CONFIG
GRINSIGHT_WALLET[sdk=$sdk*] = "$library" $system
OTHER_SWIFT_FLAGS = \$(inherited) -file-prefix-map "$ROOT=/build/grinsight"
OTHER_CFLAGS = \$(inherited) "-ffile-prefix-map=$ROOT=/build/grinsight"
CONFIG

say "the Xcode project"
GRINSIGHT_DISPLAY=$VER GRINSIGHT_NUMERIC=$(version numeric) GRINSIGHT_BUNDLE=$(version bundle) \
  xcodegen generate --quiet --spec "$ROOT/ios/xcode/project.yml"

check_app() { # the packed app says what it is
  local app=$1 field value
  while read -r field value; do
    [[ $(/usr/libexec/PlistBuddy -c "Print :$field" "$app/Info.plist") == "$value" ]] || { say "$field is not $value"; exit 1; }
  done <<FIELDS
CFBundleIdentifier $BUNDLE
CFBundleShortVersionString $(version numeric)
CFBundleVersion $(version bundle)
GrinSightRelease $VER
MinimumOSVersion $MINIMUM
FIELDS
  for part in GrinSight Assets.car PrivacyInfo.xcprivacy LICENSE.txt NOTICE.txt ru.lproj/Localizable.strings ru.lproj/InfoPlist.strings; do
    [[ -s "$app/$part" ]] || { say "No $part in the app"; exit 1; }
  done
  # the library for the phone holds every program of the wallet
  local web
  web=$(otool -L "$app/GrinSight" | grep -c '/WebKit\.framework/' || true)
  [[ "$web" == 0 ]] || { say "The window links a browser"; exit 1; }
}

if [[ "$stage" == simulator ]]; then
  device=$(simulator)
  xcrun simctl bootstatus "$device" -b
  say "the tests of the window, with the real wallet in the program"
  xcode kit-tests test -scheme GrinSightKitTests -destination "id=$device" CODE_SIGNING_ALLOWED=NO
  say "the app"
  xcode app build -scheme GrinSight -configuration Debug -destination "id=$device" "${local_signature[@]}"
  APP="$BUILD/xcode/Build/Products/Debug-iphonesimulator/GrinSight.app"
  check_app "$APP"
  xcrun simctl install "$device" "$APP"
  picture() { # name, language
    local pid
    pid=$(xcrun simctl launch --terminate-running-process "$device" "$BUNDLE" -AppleLanguages "($2)" | awk 'END {print $NF}')
    [[ "$pid" =~ ^[1-9][0-9]*$ ]] || { say "The app did not start"; exit 1; }
    sleep 25
    xcrun simctl io "$device" screenshot "$OUT/$1.png"
    # a program of the simulator is a process of this computer
    kill -0 "$pid" || { say "The app has ended by itself"; exit 1; }
  }
  picture first-screen-en en
  picture first-screen-ru ru
  xcrun simctl terminate "$device" "$BUNDLE" || true
  xcrun simctl uninstall "$device" "$BUNDLE"
  say "done: pictures in $OUT"
  exit 0
fi

say "the app for an iPhone"
xcode app build -scheme GrinSight -configuration Release -sdk iphoneos -destination 'generic/platform=iOS' \
  CODE_SIGN_IDENTITY= CODE_SIGNING_ALLOWED=NO CODE_SIGNING_REQUIRED=NO
APP="$BUILD/xcode/Build/Products/Release-iphoneos/GrinSight.app"
check_app "$APP"
xcrun strip "$APP/GrinSight"
[[ $(lipo -archs "$APP/GrinSight") == arm64 ]] || { say "Unexpected architecture"; exit 1; }
python3 "$path_check" check "$CARGO_TARGET_DIR" "$APP/GrinSight"
[[ ! -e "$APP/embedded.mobileprovision" && ! -e "$APP/_CodeSignature" ]] || { say "The app must not be signed"; exit 1; }
# Without the release tree the host uses the test board, whose key is public.
mark=; [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]] || mark=-testboard
IPA="GrinSight-$VER$mark-ios-arm64-unsigned.ipa"
rm -rf "$OUT" && mkdir -p "$OUT/Payload"
ditto "$APP" "$OUT/Payload/GrinSight.app"
(cd "$OUT" && ditto -c -k --keepParent Payload "$IPA" && rm -rf Payload && unzip -tq "$IPA" && shasum -a 256 "$IPA" > SHA256SUMS.txt && cat SHA256SUMS.txt)
if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
  python3 "$ROOT/tools-release/build-record.py" record "$VER" ios-arm64 "$OUT/$IPA"
fi
say "done: $OUT/$IPA"
