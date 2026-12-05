#!/bin/bash
# Stage the pinned Tor helper beside the GrinSight services for each app architecture.
set -euo pipefail
app=$1
shift
[[ $# -ge 1 ]] || { echo "Expected an app architecture" >&2; exit 2; }
version=16.0.1
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
parts=()
for arch in "$@"; do
  case "$arch" in
    arm64)  bundle_arch=aarch64; digest=0b7d022017c31e3f972d06465bcd7ac50feb66ac825547419a934914fe4bb156 ;;
    x86_64) bundle_arch=x86_64; digest=15464d99adc3bb4de1308260d79878336b04a1ac1aeff83e10f192de7d235946 ;;
    *) echo "Unsupported macOS architecture: $arch" >&2; exit 2 ;;
  esac
  archive="tor-expert-bundle-macos-$bundle_arch-$version.tar.gz"
  if [[ -n "${GRINSIGHT_TOR_BUNDLE_DIR:-}" ]]; then
    cp "$GRINSIGHT_TOR_BUNDLE_DIR/$archive" "$scratch/$archive"
  else
    curl --fail --location --retry 2 --output "$scratch/$archive" \
      "https://archive.torproject.org/tor-package-archive/torbrowser/$version/$archive"
  fi
  (cd "$scratch" && printf '%s  %s\n' "$digest" "$archive" | shasum -a 256 -c -)
  mkdir "$scratch/$arch"
  tar -xzf "$scratch/$archive" -C "$scratch/$arch" tor/pluggable_transports/lyrebird docs/lyrebird.txt
  part="$scratch/$arch/tor/pluggable_transports/lyrebird"
  lipo "$part" -verify_arch "$arch"
  parts+=("$part")
  if [[ -f "$scratch/LICENSE" ]]; then
    cmp "$scratch/LICENSE" "$scratch/$arch/docs/lyrebird.txt"
  else
    cp "$scratch/$arch/docs/lyrebird.txt" "$scratch/LICENSE"
  fi
done
dest="$app/Contents/MacOS/bin/lyrebird"
if (( ${#parts[@]} == 1 )); then
  install -m 755 "${parts[0]}" "$dest"
else
  lipo -create "${parts[@]}" -output "$dest"
  chmod 755 "$dest"
fi
lipo "$dest" -verify_arch "$@"
install -m 644 "$scratch/LICENSE" "$app/Contents/Resources/LICENSE-lyrebird.txt"
