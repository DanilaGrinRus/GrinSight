#!/bin/sh
set -eu
launcher=$(readlink -f -- "$0")
prefix=$(dirname -- "$(dirname -- "$launcher")")
program="$prefix/lib/grinsight-wallet/grinsight"
if [ "$prefix" = /usr ]; then
    exec "$program" --installed-layout "$@"
fi
exec "$program" "$@"
