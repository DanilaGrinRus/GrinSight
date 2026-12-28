#!/bin/bash
# The Debian 10 root builds the helpers and the software-only window.
# The Debian 13 host builds the Skia window with its own system libraries.
# Both use the same Rust toolchain, locked registry and reviewed sources.
set -euo pipefail
say() { echo "$(date +%H:%M:%S) $*"; }
OLD=/srv/buster
SOURCE=$(cd -- "$(dirname -- "$0")" && pwd -P)
TOOLS=${GRINSIGHT_TOOLS:-$(dirname -- "$SOURCE")/.toolchain}
PHASE=${1:-all}
case "$PHASE" in all|core|check-ui) ;; *) echo 'expected all, core or check-ui' >&2; exit 2;; esac
qa_out=${GRINSIGHT_LINUX_QA_OUT:-}
if [[ -n "$qa_out" ]]; then
  if [[ -e $qa_out.compat || -L $qa_out.compat || $PHASE == core || -n ${GRINSIGHT_RELEASE_SOURCE_TREE:-} || $qa_out != /* || -e $qa_out || -L $qa_out || ! -d $(dirname -- "$qa_out") ]]; then
    say "GRINSIGHT_LINUX_QA_OUT requires a local UI build and an unused absolute file path"
    exit 2
  fi
fi
STAMP=$(date +%Y%m%d-%H%M)
VER=$(awk -v field=display -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
NUMERIC=$(awk -v field=numeric -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
REL=$(awk -v field=revision -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
DEB_VERSION=$(awk -v field=deb -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
export RUSTUP_TOOLCHAIN=1.100.1 RUSTUP_AUTO_INSTALL=0 CARGO_NET_OFFLINE=true
release_tree=${GRINSIGHT_RELEASE_SOURCE_TREE:-}
with_exchange=${GRINSIGHT_WITH_EXCHANGE:-0}
case "$with_exchange" in 0|1) ;; *) echo 'GRINSIGHT_WITH_EXCHANGE must be 0 or 1' >&2; exit 2;; esac
host_features=()
[[ -z "$release_tree" ]] || host_features+=(release-package)
[[ "$with_exchange" == 0 ]] || host_features+=(exchange-orkoswap)
host_features_csv=$(IFS=,; printf '%s' "${host_features[*]}")
# Without the release tree the host uses the test board, whose key is public:
# the packages say so in their names and never carry the name of a release.
package_mark=
[[ -n "$release_tree" ]] || package_mark=-testboard
archive_prefix="grinsight-$VER$package_mark"
if [[ -n "$release_tree" ]]; then
  archive_prefix="GrinSight-$VER-linux"
fi
if [[ -n "$release_tree" && "$PHASE" == all ]]; then
  record_script="$SOURCE/tools-release/build-record.py"
  record_tool=(python3 "$record_script")
  # A worktree created on Windows has a drive-letter gitdir. Native Git in
  # WSL cannot resolve it. Only the two receipt operations need Windows Git.
  if [[ -f "$SOURCE/../.git" ]] && grep -Eq '^gitdir: [A-Za-z]:' "$SOURCE/../.git"; then
    record_tool=(py.exe -3 -B "$(wslpath -w "$record_script")")
  fi
  record_tool+=(--source-tree "$release_tree" --vendor-fingerprint "${GRINSIGHT_VENDOR_FINGERPRINT:-}")
  "${record_tool[@]}" begin
fi

# Every checkout targeting this Debian root shares its toolchain and mounts.
# Keep their setup and cleanup exclusive through the final package receipt.
mkdir -p /run/lock
exec 9>/run/lock/grinsight-linux-builder.lock
say "waiting for the Debian 10 build root"
flock -x 9

WORK=
PACK_WORK=
owned_mounts=()
cleanup() {
  local status=$? mount_failed=0 i dir
  trap - EXIT
  for ((i=${#owned_mounts[@]} - 1; i >= 0; i--)); do
    dir=${owned_mounts[i]}
    if mountpoint -q "$dir" && ! umount "$dir"; then
      say "could not unmount $dir"
      mount_failed=1
    fi
  done
  if [[ -n "$WORK" ]]; then
    if ((mount_failed)); then
      say "keeping the workspace with a remaining mount: $WORK"
    elif ! rm -rf -- "$WORK"; then
      status=1
    fi
  fi
  if [[ -n "$PACK_WORK" ]] && ! rm -rf -- "$PACK_WORK"; then
    status=1
  fi
  if ((mount_failed && status == 0)); then
    status=1
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Keep provisioning separate. A missing input must never trigger a download.
[[ -x "$OLD/root/.cargo/bin/cargo" ]] || { say "Prepare the Debian 10 root first"; exit 1; }
tools=(python3 rsync)
[[ $PHASE != all ]] || tools+=(rpmbuild rpm2cpio cpio)
for tool in "${tools[@]}"; do
  command -v "$tool" >/dev/null || { say "Missing build tool: $tool"; exit 1; }
done
if ! mountpoint -q "$OLD/proc"; then
  owned_mounts+=("$OLD/proc")
  mount -t proc proc "$OLD/proc"
fi
if ! mountpoint -q "$OLD/dev"; then
  owned_mounts+=("$OLD/dev")
  mount --bind /dev "$OLD/dev"
fi
chroot "$OLD" bash -c 'ldd --version | head -1; /root/.cargo/bin/rustc --version'

say "copying the candidate sources from $SOURCE"
WORK=$(mktemp -d "$OLD/root/grinsight-linux.XXXXXXXX")
CHROOT_WORK="/root/${WORK##*/}"
mkdir -p "$WORK/src"
# Cargo ties compiled libraries to their path. Building under the temporary name would
# compile all of them for every release, so the copy is mounted at one place.
CHROOT_SRC=/root/grinsight-linux-src
SRC="$OLD$CHROOT_SRC"
mkdir -p "$SRC"
if mountpoint -q "$SRC"; then say "The source mount is already active: $SRC"; exit 1; fi
owned_mounts+=("$SRC")
mount --bind "$WORK/src" "$SRC"
mount --make-private "$SRC"
rsync -a --exclude '/target*' --exclude '/vendor-crates' --exclude '/ui/vendor-crates' \
  --exclude '/transport/vendor-sets' --exclude '/*.log' --exclude '/logs/' --exclude '/points-out/' "$SOURCE/" "$SRC/"
# Our own crates are compared by file time, and another checkout may bring older files.
# Fresh times compile them every time. Vendored libraries are compared by checksum.
find "$SRC" -type f -exec touch {} +
# Use only this checkout's prepared registries, without duplicating them inside the chroot.
for dir in vendor-crates; do
  [[ -d "$SOURCE/$dir" ]] || { say "Missing $dir; run tools-audit/release-cargo-sources.py prepare first"; exit 1; }
  dest="$SRC/$dir"
  mkdir -p "$dest"
  if mountpoint -q "$dest"; then say "Registry mount already active: $dest"; exit 1; fi
  owned_mounts+=("$dest")
  mount --bind "$SOURCE/$dir" "$dest"
  mount -o remount,bind,ro "$dest"
done

say "building (glibc 2.28)"
# The builder lock remains held through packaging. Keep Cargo artifacts
# separate from the temporary source tree and package staging.
CHROOT_CACHE=${GRINSIGHT_LINUX_CACHE:-/root/grinsight-cargo} # a path inside the Debian 10 root
CACHE="$OLD$CHROOT_CACHE"
mkdir -p "$CACHE"
unset FORCE_SKIA_BUILD FORCE_SKIA_BINARIES_DOWNLOAD DOCS_RS SKIA_DEBUG \
  SKIA_USE_SYSTEM_LIBRARIES SKIA_BUILD_DEFINES SKIA_GN_ARGS \
  SKIA_SOURCE_DIR SKIA_LIBRARY_SEARCH_PATH SKIA_BINARIES_URL
if [[ $PHASE != core ]]; then
  desktop_bin="$OLD/root/.rustup/toolchains/$RUSTUP_TOOLCHAIN-x86_64-unknown-linux-gnu/bin"
  [[ -x "$desktop_bin/cargo" ]] || { say "Missing pinned toolchain for the Skia window"; exit 1; }
  SKIA_BINARIES_URL=$(python3 "$SRC/tools-release/stage-skia.py" \
    --cache "${GRINSIGHT_SKIA_CACHE:-$TOOLS/skia}" \
    --stage "$CACHE/skia" --receipt "$WORK/SKIA-INPUTS.txt" x86_64-unknown-linux-gnu)
  cat "$WORK/SKIA-INPUTS.txt"
  say "generating the window code"
  PATH="$desktop_bin:$PATH" CARGO_TARGET_DIR="$CACHE/desktop" CARGO_HOME="$CACHE/desktop-cargo" \
    python3 "$SRC/ui/app/layout/generate.py" --target x86_64-unknown-linux-gnu --locked
fi
if [[ $PHASE == all ]]; then
  pins="$SRC/tools-release/tor-bundle.txt"
  PT_VER=$(awk -F= '$1 == "version" { sub(/\r$/, "", $2); print $2 }' "$pins")
  PT=tor-expert-bundle-linux-x86_64-$PT_VER.tar.gz
  PT_SUM=$(awk -F= '$1 == "linux-x86_64" { sub(/\r$/, "", $2); print $2 }' "$pins")
  PT_ARCHIVE="$WORK/$PT"
  cp -- "${GRINSIGHT_TOR_BUNDLE_DIR:-/root}/$PT" "$PT_ARCHIVE"
  printf '%s  %s\n' "$PT_SUM" "$PT_ARCHIVE" | sha256sum -c -
fi
core_jobs=$(python3 "$SOURCE/tools-release/build-jobs.py" core)
ui_jobs=$(python3 "$SOURCE/tools-release/build-jobs.py" ui)
lanes=$(python3 "$SOURCE/tools-release/build-jobs.py" lanes)
[[ $lanes == 1 ]] || core_jobs=4
say "Cargo jobs: core=$core_jobs in $lanes lanes, ui=$ui_jobs"
chroot "$OLD" bash -c 'set -e; export PATH=/root/.cargo/bin:$PATH CARGO_TARGET_DIR="$7/target"
  build_dir=$2 source_dir=$9
  export CARGO_BUILD_JOBS="$5"
  b() {
    local t=$SECONDS
    (cd "$source_dir/$1" && shift && cargo build --release --locked --offline --timings -q "$@")
    echo "  $1 built in $((SECONDS - t)) s"
  }
  # Each lane keeps its own folder, see tools-release/build-lanes.ps1. Their programs are copied to the first one.
  lane() { # number, then the function that builds it
    export CARGO_TARGET_DIR="$CARGO_TARGET_DIR-$1"
    "$2"
  }
  flags=()
  [[ -z "$3" ]] || flags+=(--features "$3")
  phase=$1 exchange=$4 lanes=$8
  first() {
    b paycore/host --bin fly-paycore-host "${flags[@]}"
    if [[ $phase != check-ui && $exchange == 1 ]]; then b transport/exchange-orkoswap --bin fly-exchange; fi
  }
  second() { b chain/fly-chain --bin fly-chain; b transport/board-nostr --bin fly-board; }
  third() { b transport/mailbox-nostr --bin fly-mailbox; b onion --bin fly-onion; }
  if [[ $phase == check-ui ]]; then first
  elif [[ $lanes == 1 ]]; then first; (lane 1 second); (lane 2 third)
  else
    (first) & p0=$!
    (lane 1 second) & p1=$!
    (lane 2 third) & p2=$!
    failed=0
    for p in $p0 $p1 $p2; do wait $p || failed=1; done
    [[ $failed == 0 ]] || exit 1
  fi
  if [[ $phase != check-ui ]]; then
    cp "$CARGO_TARGET_DIR-1/release/fly-chain" "$CARGO_TARGET_DIR-1/release/fly-board" \
       "$CARGO_TARGET_DIR-2/release/fly-mailbox" "$CARGO_TARGET_DIR-2/release/fly-onion" "$CARGO_TARGET_DIR/release/"
  fi
  if [[ $1 == core ]]; then exit 0; fi
  b ui/app --jobs "$6" --features qa-tools --bin fly-ui
  cp "$7/target/release/fly-ui" "$build_dir/qa-compat"
  b ui/app --jobs "$6" --bin fly-ui' bash "$PHASE" "$CHROOT_WORK" "$host_features_csv" "$with_exchange" "$core_jobs" "$ui_jobs" "$CHROOT_CACHE" "$lanes" "$CHROOT_SRC"
if [[ $PHASE == core ]]; then say "core phase complete"; exit 0; fi

layout_check="$SRC/ui/app/layout/check.py"
python3 "$layout_check" --dep-info "$CACHE/target/release/fly-ui.d"

say "compatibility scenario on Debian 10"
chroot "$OLD" bash -c 'set -euo pipefail; T=$(mktemp -d); trap '\''rm -rf "$T"'\'' EXIT
  "$1/target/release/fly-ui" --check-install
  "$2/qa-compat" --scenario "$T/out" --host "$1/target/release/fly-paycore-host" --profile "$T/p" --guard-dir "$T/g" | tail -1' bash "$CHROOT_CACHE" "$CHROOT_WORK"

# The official Skia binary references newer glibc, C++ and FreeType symbols.
# Keep its compiler cache separate so native libraries never leak into compat.
modern="$CACHE/desktop"
say "building Skia on Debian 13"
(
  export PATH="$desktop_bin:$PATH" CARGO_TARGET_DIR="$modern" CARGO_HOME="$CACHE/desktop-cargo"
  export SKIA_BINARIES_URL
  cd "$SRC/ui/app"
  rustc --version
  build_window() {
    cargo build --release --locked --offline --timings --jobs "$ui_jobs" \
      --features linux-skia --bin fly-ui "$@"
  }
  build_window --features qa-tools
  cp "$modern/release/fly-ui" "$WORK/qa-skia"
  build_window
)
python3 "$layout_check" --dep-info "$modern/release/fly-ui.d"
"$modern/release/fly-ui" --check-install
"$WORK/qa-skia" --scenario "$WORK/out" --host "$CACHE/target/release/fly-paycore-host" \
  --profile "$WORK/profile" --guard-dir "$WORK/guard" | tail -1

if [[ -n $qa_out ]]; then
  python3 - "$WORK/qa-skia" "$qa_out" "$WORK/qa-compat" "$qa_out.compat" <<'PY'
import os, shutil, sys
for source, target in zip(sys.argv[1::2], sys.argv[2::2]):
    with open(source, "rb") as src, open(target, "xb") as dst:
        shutil.copyfileobj(src, dst)
        os.fchmod(dst.fileno(), 0o755)
PY
  sha256sum -- "$qa_out" "$qa_out.compat"
fi
if [[ $PHASE == check-ui ]]; then
  say "UI check complete"
  exit 0
fi

PACK_WORK=$(mktemp -d /tmp/grinsight-linux-package.XXXXXXXX)
OUT="$PACK_WORK/out"
mkdir "$OUT"
artifacts=()
# Keep the established names for Skia. All eight files share one manifest.
for edition in skia compat; do
  window="$modern/release/fly-ui"
  suffix=
  recipe=PKGBUILD
  if [[ $edition == compat ]]; then
    suffix=-compat
    recipe=PKGBUILD.compat
    window="$CACHE/target/release/fly-ui"
  fi
  DEB="$OUT/grinsight_${DEB_VERSION}_amd64$package_mark$suffix.deb"
  if [[ -n "$release_tree" ]]; then DEB="$OUT/$archive_prefix$suffix-amd64.deb"; fi
  RELEASE_RPM="$archive_prefix$suffix-x86_64.rpm"
  TGZ="$archive_prefix$suffix-x86_64.tar.gz"
  # Each format is extracted and tested before adding it to the set.
  (
    PACK_WORK="$PACK_WORK/$edition"
    mkdir "$PACK_WORK"
    source "$SRC/tools-release/package-linux.sh"
  )
  artifacts+=("$(basename "$DEB")" "$RELEASE_RPM" "$TGZ" "$recipe")
done
(cd "$OUT" && sha256sum -- "${artifacts[@]}" > SHA256SUMS.txt)
PUBLISH=${GRINSIGHT_PUBLISH:-$(dirname -- "$SOURCE")/dist}
mkdir -p -- "$PUBLISH"
DEST=$(mktemp -d "$PUBLISH/linux-$VER-$STAMP.XXXXXXXX")
(cd "$OUT" && cp -- "${artifacts[@]}" SHA256SUMS.txt "$DEST/")
cp -- "$WORK/SKIA-INPUTS.txt" "$DEST/"
(cd "$DEST" && sha256sum --check SHA256SUMS.txt)
if [[ -n "$release_tree" ]]; then
  (cd "$DEST" && "${record_tool[@]}" record "$VER" linux-x86_64 "${artifacts[@]}")
fi
say "done: $DEST"
