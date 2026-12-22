#!/bin/sh
# Verifies: crates.io archive (by SHA-256) + vendor/<dir>/local.patch == vendor/<dir>.
# Usage: tools-audit/check-vendor-crate.sh <dir under vendor/> <the .crate file from crates.io>
#   tor-hsservice-0.49.0-publication  tor-hsservice-0.49.0.crate
#   emissary-core-0.4.0-p256         emissary-core-0.4.0.crate
#   scrypt-0.9-research    scrypt-0.9.0.crate
# The archives: https://static.crates.io/crates/<name>/<name>-<version>.crate
set -eu
DIR=${1:?usage: check-vendor-crate.sh <dir> <crate file>}
CRATE=${2:?usage: check-vendor-crate.sh <dir> <crate file>}
case "$DIR" in
  tor-hsservice-0.49.0-publication) NAME=tor-hsservice-0.49.0; SHA=0cfbd1aa7939e12a7dc56b6eefc1e44444de1f0bdf1a5fbd2eb897e4286733c9; EXTRA="BASE.md" ;;
  emissary-core-0.4.0-p256) NAME=emissary-core-0.4.0; SHA=e692804ee14aabec450229057249c72e05c99c078fbaac36c611e583bad83312; EXTRA="BASE.md" ;;
  scrypt-0.9-research) NAME=scrypt-0.9.0; SHA=ba0aaf3911fff0d942c10a49779de7754699810fc7dbe3df515613b2ecc8195a; EXTRA="FLY_RESEARCH_ORIGIN.md" ;;
  *) echo "unknown folder $DIR" >&2; exit 2 ;;
esac
HERE=$(cd "$(dirname "$0")/.." && pwd)
VENDOR="$HERE/vendor/$DIR"
if [ "$DIR" = tor-hsservice-0.49.0-publication ]; then VENDOR="$HERE/transport/vendor/$DIR"; fi
GOT=$(sha256sum "$CRATE" | cut -c1-64)
[ "$GOT" = "$SHA" ] || { echo "$CRATE is not $NAME from crates.io: $GOT" >&2; exit 2; }
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/x" "$WORK/a2"
tar -xzf "$CRATE" -C "$WORK/x"
mv "$WORK/x/$NAME" "$WORK/a2/$DIR"
if [ -f "$VENDOR/OMITTED.txt" ]; then
    sed 's/\r$//' "$VENDOR/OMITTED.txt" | while read -r f; do rm -f "$WORK/a2/$DIR/$f"; done
    find "$WORK/a2/$DIR" -type d -empty -delete
fi
(cd "$WORK/a2" && patch -s -p1 < "$VENDOR/local.patch")
if diff -r -x BASE.md -x local.patch -x OMITTED.txt -x "$EXTRA" "$WORK/a2/$DIR" "$VENDOR" > "$WORK/diff"; then
    echo "${VENDOR#"$HERE/"} = $NAME (crates.io) + local.patch"
else
    cat "$WORK/diff" >&2
    echo "${VENDOR#"$HERE/"} differs from $NAME + local.patch" >&2
    exit 1
fi
