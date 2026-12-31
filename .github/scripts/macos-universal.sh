#!/bin/bash
# One GrinSight image for both processors of a Mac, out of the two that were
# built and tested on their own processors. Nothing is compiled here: every
# program keeps, bit for bit, the code it was tested with.
# macos-universal.sh join <directory: Apple silicon> <directory: Intel> <new directory>
# macos-universal.sh check <directory with the joint image>
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd -P)
say() { echo "$(date +%H:%M:%S) $*"; }
fail() { echo "$*" >&2; exit 1; }
[[ $(uname -s) == Darwin ]] || fail "Requires macOS."

only() { # the one file of this kind in a directory
  local found=() one
  while IFS= read -r one; do found+=("$one"); done < <(find "$1" -maxdepth 1 -type f -name "$2")
  [[ ${#found[@]} -eq 1 ]] || fail "Expected one $2 in $1, found ${#found[@]}"
  printf '%s\n' "${found[0]}"
}

mounts=()
work=$(mktemp -d)
cleanup() {
  local one
  for one in ${mounts[@]+"${mounts[@]}"}; do hdiutil detach -quiet "$one" || true; done
  rm -rf "$work"
}
trap cleanup EXIT

open_image() { # image, name of the mount point
  mkdir "$work/$2"
  hdiutil verify -quiet "$1"
  hdiutil attach "$1" -quiet -readonly -nobrowse -mountpoint "$work/$2"
  mounts+=("$work/$2")
  codesign --verify --deep --strict "$work/$2/GrinSight.app"
}

property() { /usr/libexec/PlistBuddy -c "Print :$2" "$1/Contents/Info.plist"; }

programs() { (cd "$1/Contents/MacOS" && find . -type f | sort); }

if [[ ${1:-} == join && $# -eq 4 ]]; then
  arm=$(only "$2" '*-macos-arm64.dmg'); intel=$(only "$3" '*-macos-x64.dmg'); out=$4
  name=$(basename "$arm" -macos-arm64.dmg)
  [[ "$(basename "$intel" -macos-x64.dmg)" == "$name" ]] || fail "The two images are of different versions"
  version=${name#GrinSight-}
  for pair in "$arm|macos-arm64" "$intel|macos-x64"; do
    image=${pair%|*}
    (cd "$(dirname "$image")" && shasum -a 256 -c SHA256SUMS.txt)
    if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
      sum=$(shasum -a 256 "$image" | cut -d' ' -f1)
      printf 'grinsight-build-v1\n%s\n%s\n%s\n%s  %s\n' "$GRINSIGHT_RELEASE_SOURCE_TREE" "$version" "${pair#*|}" "$sum" "$(basename "$image")" \
        | cmp - "$image.build.txt" || fail "The receipt does not match: $image"
    fi
  done
  open_image "$arm" arm
  open_image "$intel" intel
  A="$work/arm/GrinSight.app"; I="$work/intel/GrinSight.app"
  [[ "$(programs "$A")" == "$(programs "$I")" ]] || fail "The two packages hold different programs"
  # Everything that is not a program must be the same file. The icon is drawn
  # by the system of each machine and may differ in its compression. The list
  # of properties differs in one thing, the oldest system of each processor.
  different=$(diff -rq -x MacOS -x _CodeSignature -x GrinSight.icns -x Info.plist "$A" "$I" || true)
  [[ -z "$different" ]] || fail "$different"
  old_arm=$(property "$A" LSMinimumSystemVersion); old_intel=$(property "$I" LSMinimumSystemVersion)
  cp "$A/Contents/Info.plist" "$work/arm.plist"; cp "$I/Contents/Info.plist" "$work/intel.plist"
  for list in "$work/arm.plist" "$work/intel.plist"; do
    /usr/libexec/PlistBuddy -c 'Delete :LSMinimumSystemVersion' "$list"
    plutil -convert xml1 "$list"
  done
  cmp "$work/arm.plist" "$work/intel.plist"
  [[ -s "$A/Contents/Resources/GrinSight.icns" && -s "$I/Contents/Resources/GrinSight.icns" ]] || fail "No icon"

  mkdir "$out"
  APP="$work/joint/GrinSight.app"
  mkdir "$work/joint"
  ditto "$A" "$APP"
  rm -rf "$APP/Contents/_CodeSignature"
  lowest=$(printf '%s\n' "$old_arm" "$old_intel" | sort -V | head -1)
  /usr/libexec/PlistBuddy -c "Set :LSMinimumSystemVersion $lowest" \
    -c 'Add :LSMinimumSystemVersionByArchitecture dict' \
    -c "Add :LSMinimumSystemVersionByArchitecture:arm64 string $old_arm" \
    -c "Add :LSMinimumSystemVersionByArchitecture:x86_64 string $old_intel" "$APP/Contents/Info.plist"
  plutil -lint -s "$APP/Contents/Info.plist"
  say "oldest systems: Apple silicon $old_arm, Intel $old_intel"
  while IFS= read -r program; do
    joint="$APP/Contents/MacOS/$program"
    rm "$joint"
    lipo -create "$A/Contents/MacOS/$program" "$I/Contents/MacOS/$program" -output "$joint"
    chmod 755 "$joint"
    [[ $(lipo -archs "$joint" | tr ' ' '\n' | sort | tr '\n' ' ') == "arm64 x86_64 " ]] || fail "Unexpected processors: $program"
    lipo "$joint" -thin arm64 -output "$work/thin"; cmp "$work/thin" "$A/Contents/MacOS/$program"
    lipo "$joint" -thin x86_64 -output "$work/thin"; cmp "$work/thin" "$I/Contents/MacOS/$program"
  done < <(programs "$A")
  # The programs in bin keep the signatures they were tested with. Only the
  # bundle is signed anew, and with it the window: its seal names the others.
  codesign --force -s - "$APP"
  codesign --verify --deep --strict --all-architectures "$APP"
  while IFS= read -r program; do
    [[ "$program" == ./bin/* ]] || continue
    lipo "$APP/Contents/MacOS/$program" -thin arm64 -output "$work/thin"; cmp "$work/thin" "$A/Contents/MacOS/$program"
    lipo "$APP/Contents/MacOS/$program" -thin x86_64 -output "$work/thin"; cmp "$work/thin" "$I/Contents/MacOS/$program"
  done < <(programs "$A")

  DMG="$out/$name-macos-universal.dmg"
  hdiutil create -quiet -volname GrinSight -srcfolder "$work/joint" -format UDZO "$DMG"
  open_image "$DMG" made
  diff -qr "$APP" "$work/made/GrinSight.app"
  (cd "$out" && shasum -a 256 "$(basename "$DMG")" > SHA256SUMS.txt && cat SHA256SUMS.txt)
  if [[ -n "${GRINSIGHT_RELEASE_SOURCE_TREE:-}" ]]; then
    python3 "$ROOT/Source/tools-release/build-record.py" record "$version" macos-universal "$DMG"
  fi
  say "done: $DMG ($(($(stat -f %z "$DMG") / 1048576)) MB)"
elif [[ ${1:-} == check && $# -eq 2 ]]; then
  image=$(only "$2" '*-macos-universal.dmg')
  (cd "$2" && shasum -a 256 -c SHA256SUMS.txt)
  open_image "$image" joint
  # copied out of the image, as its owner does
  ditto "$work/joint/GrinSight.app" "$work/GrinSight.app"
  APP="$work/GrinSight.app"
  own=$(uname -m)
  codesign --verify --deep --strict --all-architectures "$APP"
  "$APP/Contents/MacOS/grinsight" --check-install
  # every program of the package starts on this processor: one that cannot be
  # loaded ends with a signal or with 126, whatever it says of its arguments
  while IFS= read -r program; do
    [[ "$program" == ./bin/* ]] || continue
    lipo "$APP/Contents/MacOS/$program" -verify_arch "$own"
    code=0
    "$APP/Contents/MacOS/$program" --version </dev/null >"$work/said" 2>&1 &
    child=$!
    ( sleep 15; kill -TERM "$child" 2>/dev/null ) & guard=$!
    wait "$child" || code=$?
    kill "$guard" 2>/dev/null || true; wait "$guard" 2>/dev/null || true
    # 143: it was still running after 15 seconds, so it was loaded
    [[ $code -lt 126 || $code -eq 143 ]] || { cat "$work/said"; fail "$program does not start on $own: $code"; }
    say "$program starts on $own ($code)"
  done < <(programs "$APP")
  python3 "$ROOT/Source/tools-release/check-webtunnel.py" "$APP/Contents/MacOS/bin/lyrebird"
  say "the joint image works on $own"
else
  fail "Usage: $0 join <Apple silicon> <Intel> <new directory> | check <directory>"
fi
