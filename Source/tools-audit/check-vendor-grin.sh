#!/bin/sh
# Verifies: upstream commit + vendor/grin/local.patch == vendor/grin.
# Usage: tools-audit/check-vendor-grin.sh <checkout of mimblewimble/grin>
set -eu
COMMIT=27958344011ee5a306a13e5a94552e2163b10450
UPSTREAM=${1:?usage: check-vendor-grin.sh <checkout of mimblewimble/grin>}
HERE=$(cd "$(dirname "$0")/.." && pwd)
VENDOR="$HERE/vendor/grin"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/all" "$WORK/base/grin"
git -C "$UPSTREAM" cat-file -e "$COMMIT^{commit}" || { echo "the checkout does not have commit $COMMIT" >&2; exit 2; }
git -C "$UPSTREAM" archive "$COMMIT" chain core keychain p2p store util Cargo.toml | tar -x -C "$WORK/all"
# keep the upstream files this folder keeps
(cd "$WORK/all" && find . -type f | sort) > "$WORK/upstream"
sed 's/\r$//' "$VENDOR/OMITTED.txt" | sort > "$WORK/omitted"
comm -23 "$WORK/upstream" "$WORK/omitted" > "$WORK/kept"
(cd "$WORK/all" && tar -cf - -T "$WORK/kept") | tar -xf - -C "$WORK/base/grin"
(cd "$WORK/base" && patch -s -p1 < "$VENDOR/local.patch")
if diff -r -x PATCHES.md -x BASE.md -x OMITTED.txt -x local.patch "$WORK/base/grin" "$VENDOR" > "$WORK/diff"; then
    echo "vendor/grin = $COMMIT + local.patch"
else
    cat "$WORK/diff" >&2
    echo "vendor/grin differs from $COMMIT + local.patch" >&2
    exit 1
fi
