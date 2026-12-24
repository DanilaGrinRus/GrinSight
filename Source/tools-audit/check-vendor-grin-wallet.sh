#!/bin/sh
# Verifies: upstream commit - REMOVED.txt + vendor/grin-wallet-upstream/local.patch == vendor/grin-wallet-upstream.
# Usage: tools-audit/check-vendor-grin-wallet.sh <checkout of mimblewimble/grin-wallet>
set -eu
COMMIT=f097811ee953fc81be4e70435d6ef845b6b2e8c9
UPSTREAM=${1:?usage: check-vendor-grin-wallet.sh <checkout of mimblewimble/grin-wallet>}
HERE=$(cd "$(dirname "$0")/.." && pwd)
VENDOR="$HERE/vendor/grin-wallet-upstream"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/a2/grin-wallet-upstream"
git -C "$UPSTREAM" cat-file -e "$COMMIT^{commit}" || { echo "the checkout does not have commit $COMMIT" >&2; exit 2; }
git -C "$UPSTREAM" archive "$COMMIT" libwallet config util Cargo.toml LICENSE | tar -x -C "$WORK/a2/grin-wallet-upstream"
# The parts named in REMOVED.txt are not carried here; REMOVED.md says why.
while IFS= read -r part; do
    [ -n "$part" ] || continue
    test -e "$WORK/a2/grin-wallet-upstream/$part" || { echo "REMOVED.txt names $part, which upstream does not have" >&2; exit 1; }
    test ! -e "$VENDOR/$part" || { echo "$part is named in REMOVED.txt but is here" >&2; exit 1; }
    rm -rf "$WORK/a2/grin-wallet-upstream/$part"
done < "$VENDOR/REMOVED.txt"
(cd "$WORK/a2" && patch -s -p1 < "$VENDOR/local.patch")
if diff -r -x README-FLY.md -x BASE.md -x local.patch -x REMOVED.md -x REMOVED.txt "$WORK/a2/grin-wallet-upstream" "$VENDOR" > "$WORK/diff"; then
    echo "vendor/grin-wallet-upstream = $COMMIT + local.patch"
else
    cat "$WORK/diff" >&2
    echo "vendor/grin-wallet-upstream differs from $COMMIT + local.patch" >&2
    exit 1
fi
