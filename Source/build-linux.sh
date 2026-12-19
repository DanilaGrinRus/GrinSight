#!/bin/bash
# Inside GrinSightBuild (Debian 13), as root. Builds the four programs in a
# Debian 10 root (glibc 2.28), so they run on Debian 10+, Ubuntu 20.04+ and
# Mint 20+, RHEL/CentOS Stream/Rocky/Alma 8+, Fedora and Arch; packs a .deb,
# an .rpm and a .tar.gz with a PKGBUILD for Arch; runs the interface scenario
# on the oldest system (Debian 10) and on the newest (Debian 13, from the
# extracted .deb); copies the packages to C:\DHW\dist\.
set -euo pipefail
say() { echo "$(date +%H:%M:%S) $*"; }
OLD=/srv/buster
SOURCE=$(cd -- "$(dirname -- "$0")" && pwd -P)
PHASE=${1:-all}
case "$PHASE" in all|core) ;; *) echo 'expected all or core' >&2; exit 2;; esac
STAMP=$(date +%Y%m%d-%H%M)
VER=$(awk -v field=display -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
NUMERIC=$(awk -v field=numeric -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
REL=$(awk -v field=revision -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
DEB_VERSION=$(awk -v field=deb -f "$SOURCE/package-version.awk" "$SOURCE/ui/app/src/lib.rs")
export DEBIAN_FRONTEND=noninteractive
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
if [[ -n "$release_tree" && "$PHASE" == all ]]; then
  record_script="$SOURCE/tools-release/build-record.py"
  record_tool=(python3 "$record_script")
  if ! command -v python3 >/dev/null && command -v wslpath >/dev/null && command -v py.exe >/dev/null; then
    record_tool=(py.exe -3 "$(wslpath -w "$record_script")")
  fi
  record_tool+=(--source-tree "$release_tree" --vendor-fingerprint "${GRINSIGHT_VENDOR_FINGERPRINT:-}")
  "${record_tool[@]}" begin
  archive_prefix="GrinSight-$VER-linux"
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

# ---- the old root, once
if [ ! -x "$OLD/usr/bin/apt-get" ]; then
  say "making the Debian 10 root"
  apt-get install -y -q --no-install-recommends debootstrap debian-archive-keyring rpm >/dev/null
  KEYS=/usr/share/keyrings/debian-archive-removed-keys.gpg
  debootstrap --variant=minbase --keyring="$KEYS" buster "$OLD" http://archive.debian.org/debian >/dev/null
fi
command -v rpmbuild >/dev/null || apt-get install -y -q --no-install-recommends rpm >/dev/null
if ! mountpoint -q "$OLD/proc"; then
  owned_mounts+=("$OLD/proc")
  mount -t proc proc "$OLD/proc"
fi
if ! mountpoint -q "$OLD/dev"; then
  owned_mounts+=("$OLD/dev")
  mount --bind /dev "$OLD/dev"
fi
cp /etc/resolv.conf "$OLD/etc/resolv.conf"

if [ ! -x "$OLD/root/.cargo/bin/cargo" ]; then
  say "tools in the Debian 10 root"
  chroot "$OLD" bash -c 'set -e; export DEBIAN_FRONTEND=noninteractive
    echo "deb http://archive.debian.org/debian buster main" > /etc/apt/sources.list
    apt-get update -q >/dev/null
    apt-get install -y -q --no-install-recommends build-essential pkg-config curl ca-certificates dpkg-dev file \
      libfontconfig1-dev libfreetype6-dev libxkbcommon-dev libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev libgl1-mesa-dev libegl1-mesa-dev clang >/dev/null
    curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.1 >/dev/null'
fi
chroot "$OLD" bash -c 'ldd --version | head -1; /root/.cargo/bin/rustc --version'

chroot "$OLD" bash -c 'set -e; export PATH=/root/.cargo/bin:$PATH; rustup toolchain install 1.100.1 --profile minimal --no-self-update'
say "copying the candidate sources from $SOURCE"
WORK=$(mktemp -d "$OLD/root/grinsight-linux.XXXXXXXX")
CHROOT_WORK="/root/${WORK##*/}"
SRC="$WORK/src"
mkdir -p "$SRC"
rsync -a --exclude '/target*' --exclude '/vendor-crates' --exclude '/ui/vendor-crates' \
  --exclude '/transport/vendor-sets' --exclude '/*.log' --exclude '/logs/' --exclude '/points-out/' "$SOURCE/" "$SRC/"
# Use only this checkout's prepared registries, without duplicating them inside the chroot.
for dir in vendor-crates ui/vendor-crates transport/vendor-sets; do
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
CHROOT_CACHE=/root/grinsight-cargo
CACHE="$OLD$CHROOT_CACHE"
mkdir -p "$CACHE"
core_jobs=1
ui_jobs=1
if command -v python3 >/dev/null; then
  core_jobs=$(python3 "$SOURCE/tools-release/build-jobs.py" core)
  ui_jobs=$(python3 "$SOURCE/tools-release/build-jobs.py" ui)
fi
chroot "$OLD" bash -c 'set -e; export PATH=/root/.cargo/bin:$PATH CARGO_TARGET_DIR="$7/target"
  build_dir=$2
  export CARGO_BUILD_JOBS="$5"
  b() {
    local t=$SECONDS
    (cd "$build_dir/src/$1" && shift && cargo build --release --locked --offline --timings -q "$@")
    echo "  built in $((SECONDS - t)) s"
  }
  flags=()
  [[ -z "$3" ]] || flags+=(--features "$3")
  b paycore/host --bin fly-paycore-host "${flags[@]}"
  b chain/fly-chain --bin fly-chain
  b transport/mailbox-nostr --bin fly-mailbox
  b transport/board-nostr --bin fly-board
  if [[ $4 == 1 ]]; then b transport/exchange-orkoswap --bin fly-exchange; fi
  b onion --bin fly-onion
  if [[ $1 == core ]]; then exit 0; fi
  CARGO_TARGET_DIR="$7/target-ui" b ui/app --jobs "$6" --features qa-tools --bin fly-ui
  cp "$7/target-ui/release/fly-ui" "$build_dir/qa-ui"
  CARGO_TARGET_DIR="$7/target-ui" b ui/app --jobs "$6" --bin fly-ui' bash "$PHASE" "$CHROOT_WORK" "$host_features_csv" "$with_exchange" "$core_jobs" "$ui_jobs" "$CHROOT_CACHE"
if [[ $PHASE == core ]]; then say "core phase complete"; exit 0; fi

layout_check="$SRC/ui/app/layout/stages/check.py"
layout_deps="$CACHE/target-ui/release/fly-ui.d"
if command -v python3 >/dev/null; then
  python3 "$layout_check" --dep-info "$layout_deps"
else
  py.exe -3 "$(wslpath -w "$layout_check")" --dep-info "$(wslpath -w "$layout_deps")"
fi

say "scenario on Debian 10 (the oldest system)"
chroot "$OLD" bash -c 'set -euo pipefail; T=$(mktemp -d); trap '\''rm -rf "$T"'\'' EXIT
  "$1/target-ui/release/fly-ui" --check-install
  "$2/qa-ui" --scenario "$T/out" --host "$1/target/release/fly-paycore-host" --profile "$T/p" --guard-dir "$T/g" | tail -1' bash "$CHROOT_CACHE" "$CHROOT_WORK"

# ---- one fresh tree for every package
PACK_WORK=$(mktemp -d /tmp/grinsight-linux-package.XXXXXXXX)
TREE="$PACK_WORK/tree"
mkdir "$TREE"
# Keep the published Flutter package grinsight installable alongside this one.
PACKAGE=grinsight-wallet
LIB=/usr/lib/$PACKAGE
install -D -m755 "$CACHE/target-ui/release/fly-ui" "$TREE$LIB/grinsight"
install -D -m755 "$CACHE/target/release/fly-paycore-host" "$TREE$LIB/bin/grinsight-host"
helpers=(chain mailbox onion board)
[[ "$with_exchange" == 0 ]] || helpers+=(exchange)
for p in "${helpers[@]}"; do
  install -D -m755 "$CACHE/target/release/fly-$p" "$TREE$LIB/bin/grinsight-$p"
done
strip "$TREE$LIB/grinsight" "$TREE$LIB/bin/"*
# The program for Tor bridges is not built here: the lyrebird of the official Tor Expert
# Bundle. Its SHA-256 is the one of the list of checksums signed by the Tor Browser
# developers (checked when the Windows package is made: get-tor-bridge-programs.ps1).
pins="$SOURCE/tools-release/tor-bundle.txt"
PT_VER=$(awk -F= '$1 == "version" { sub(/\r$/, "", $2); print $2 }' "$pins")
PT=tor-expert-bundle-linux-x86_64-$PT_VER.tar.gz
PT_SUM=$(awk -F= '$1 == "linux-x86_64" { sub(/\r$/, "", $2); print $2 }' "$pins")
PT_ARCHIVE="$PACK_WORK/$PT"
if [ -f "/root/$PT" ]; then
  cp -- "/root/$PT" "$PT_ARCHIVE"
else
  curl -fsSL --retry 2 -o "$PT_ARCHIVE" "https://archive.torproject.org/tor-package-archive/torbrowser/$PT_VER/$PT"
fi
printf '%s  %s\n' "$PT_SUM" "$PT_ARCHIVE" | sha256sum -c - || { say "the Tor Expert Bundle was not accepted"; exit 1; }
mkdir -p "$PACK_WORK/pt" && tar -xzf "$PT_ARCHIVE" -C "$PACK_WORK/pt"
install -D -m755 "$PACK_WORK/pt/tor/pluggable_transports/lyrebird" "$TREE$LIB/bin/lyrebird"
install -D -m644 "$PACK_WORK/pt/docs/lyrebird.txt" "$TREE/usr/share/doc/$PACKAGE/LICENSE-lyrebird.txt"
say "lyrebird: $(sha256sum "$TREE$LIB/bin/lyrebird" | cut -c1-16) $(stat -c %s "$TREE$LIB/bin/lyrebird") bytes"
mkdir -p "$TREE/usr/bin"
install -m755 "$SRC/dist-files/grinsight-wallet.sh" "$TREE/usr/bin/$PACKAGE"
# The window's 1254 px picture scaled to 768 px; remake it when dist-files/grinsight-icon-source.png changes.
install -D -m644 "$SRC/dist-files/grinsight-icon-768.png" "$TREE/usr/share/pixmaps/$PACKAGE.png"
mkdir -p "$TREE/usr/share/applications" "$TREE/usr/share/doc/$PACKAGE" "$TREE/usr/share/licenses/$PACKAGE"
cat > "$TREE/usr/share/applications/$PACKAGE.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=GrinSight
Comment=Grin wallet
Comment[ru]=Кошелёк Grin
Exec=$PACKAGE
Icon=$PACKAGE
Terminal=false
Categories=Office;Finance;
DESK
cp "$SRC/dist-files/LICENSE-GPL-3.0.txt" "$TREE/usr/share/licenses/$PACKAGE/LICENSE-GPL-3.0.txt"
for font in Onest Inter DejaVu WalletCJK; do
  install -m644 "$SRC/ui/app/fonts/LICENSE-$font.txt" "$TREE/usr/share/licenses/$PACKAGE/"
done
printf 'GrinSight\nThe interface is distributed under the GNU General Public License,\nversion 3 only. The text is in /usr/share/licenses/%s/.\n' "$PACKAGE" > "$TREE/usr/share/doc/$PACKAGE/copyright"
OUT="$PACK_WORK/out" && mkdir "$OUT"

# ---- .deb (dependencies as Debian 10 names them: the lowest versions)
DEB="$OUT/grinsight_${DEB_VERSION}_amd64$package_mark.deb"
if [[ -n "$release_tree" ]]; then DEB="$OUT/$archive_prefix-amd64.deb"; fi
D="$PACK_WORK/debroot" && cp -a "$TREE" "$D" && mkdir -p "$D/DEBIAN"
printf 'deb\n' > "$D$LIB/update-package-format"
DEPS=$(chroot "$OLD" bash -c 'set -e; build_dir=$1; shift; w=$(mktemp -d); trap '\''rm -rf "$w"'\'' EXIT
  cd "$w"; mkdir debian; touch debian/control
  elf=(-e "$build_dir/target-ui/release/fly-ui" -e "$build_dir/target/release/fly-paycore-host")
  for helper in "$@"; do elf+=(-e "$build_dir/target/release/fly-$helper"); done
  dpkg-shlibdeps -O "${elf[@]}" 2>/dev/null' \
  bash "$CHROOT_CACHE" "${helpers[@]}" | sed -n 's/^shlibs:Depends=//p')
[ -n "$DEPS" ] || { say 'No ELF dependency metadata'; exit 1; }
cat > "$D/DEBIAN/control" <<CTRL
Package: $PACKAGE
Version: ${DEB_VERSION}
Architecture: amd64
Maintainer: GrinSight <grinsight@localhost>
Installed-Size: $(du -sk "$D/usr" | cut -f1)
Depends: $DEPS
Conflicts: grinsight-light
Replaces: grinsight-light
Recommends: libxkbcommon-x11-0, libwayland-client0, libgl1 | libgl1-mesa-glx, libegl1 | libegl1-mesa
Section: utils
Priority: optional
Description: GrinSight — Grin wallet
 A Grin wallet that checks the chain itself (public nodes of several
 operators, its own Tor) and keeps keys in a separate process from the window.
CTRL
dpkg-deb --build --root-owner-group "$D" "$DEB" >/dev/null
[ "$(dpkg-deb -f "$DEB" Package)" = "$PACKAGE" ]
[ "$(dpkg-deb -f "$DEB" Version)" = "$DEB_VERSION" ]
say "deb: $(basename "$DEB") — Depends: $DEPS"

# ---- .rpm (requirements found by rpm itself from the programs)
R="$PACK_WORK/rpmbuild" && mkdir -p "$R"/{SPECS,BUILD,RPMS,SOURCES,SRPMS,BUILDROOT}
cat > "$R/SPECS/$PACKAGE.spec" <<SPEC
Name: $PACKAGE
Version: $NUMERIC
Release: $REL
Summary: GrinSight — Grin wallet
License: GPL-3.0-only
BuildArch: x86_64
AutoReqProv: yes
Obsoletes: grinsight-light
Recommends: libxkbcommon-x11, libwayland-client, mesa-libGL, mesa-libEGL
%description
A Grin wallet that checks the chain itself (public nodes of several
operators, its own Tor) and keeps keys in a separate process from the window.
%install
mkdir -p %{buildroot}
cp -a $TREE/. %{buildroot}/
printf 'rpm\n' > %{buildroot}$LIB/update-package-format
%files
/usr/bin/$PACKAGE
$LIB
/usr/share/applications/$PACKAGE.desktop
/usr/share/pixmaps/$PACKAGE.png
/usr/share/doc/$PACKAGE
/usr/share/licenses/$PACKAGE
SPEC
# The same xz as the .deb: rpm's own default here is gzip, a third larger. Every rpm of RHEL 8+ and Fedora reads it.
RPM_PAYLOAD=w6.xzdio
rpmbuild --define "_topdir $R" --define "_build_id_links none" --define "debug_package %{nil}" --define "__strip /bin/true" --define "_binary_payload $RPM_PAYLOAD" -bb "$R/SPECS/$PACKAGE.spec" >/dev/null 2>&1 || { rpmbuild --define "_topdir $R" --define "_build_id_links none" --define "debug_package %{nil}" --define "_binary_payload $RPM_PAYLOAD" -bb "$R/SPECS/$PACKAGE.spec" 2>&1 | tail -20; exit 1; }
RPM=$(ls "$R"/RPMS/x86_64/*.rpm)
[ "$(rpm -qp --queryformat '%{NAME} %{VERSION}-%{RELEASE}' "$RPM")" = "$PACKAGE $NUMERIC-$REL" ]
[ "$(rpm -qp --queryformat '%{PAYLOADCOMPRESSOR}' "$RPM")" = xz ]
RELEASE_RPM="$archive_prefix-x86_64.rpm"
cp "$RPM" "$OUT/$RELEASE_RPM"
say "rpm: $RELEASE_RPM"
rpm -qpR "$RPM" 2>/dev/null | grep -v '^rpmlib' | sed 's/^/  requires: /'

# ---- .tar.gz and PKGBUILD (Arch; the archive also works by hand anywhere)
TGZ="$archive_prefix-x86_64.tar.gz"
tar -C "$TREE" --owner=0 --group=0 -czf "$OUT/$TGZ" usr
SUM=$(sha256sum "$OUT/$TGZ" | cut -d' ' -f1)
cat > "$OUT/PKGBUILD" <<PKG
# Maintainer: GrinSight
# Installs the prebuilt GrinSight (built against glibc 2.28) from the archive next to this file.
pkgname=$PACKAGE-bin
pkgver=$NUMERIC
pkgrel=$REL
pkgdesc="GrinSight — Grin wallet"
arch=('x86_64')
license=('GPL-3.0-only')
depends=('glibc' 'gcc-libs' 'fontconfig')
optdepends=('libxkbcommon-x11: X11 keyboard' 'wayland: Wayland' 'libglvnd: OpenGL')
provides=('$PACKAGE')
conflicts=('$PACKAGE' 'grinsight-light' 'grinsight-light-bin')
replaces=('grinsight-light-bin')
source=("$TGZ")
sha256sums=('$SUM')
package() {
  cp -a "\$srcdir/usr" "\$pkgdir/"
}
PKG
say "arch: $TGZ + PKGBUILD"

# Exercise the packaged ELF files, without replacing an installed copy.
dpkg-deb --extract "$DEB" "$PACK_WORK/deb-check"
mkdir -p "$PACK_WORK/rpm-check" "$PACK_WORK/tar-check"
(cd "$PACK_WORK/rpm-check" && rpm2cpio "$RPM" | cpio --quiet -id)
tar -xzf "$OUT/$TGZ" -C "$PACK_WORK/tar-check"
for format in deb rpm; do
  [ "$(cat "$PACK_WORK/$format-check$LIB/update-package-format")" = "$format" ]
done
for dir in deb-check rpm-check; do
  diff -qr -x update-package-format "$TREE/usr" "$PACK_WORK/$dir/usr"
done
diff -qr "$TREE/usr" "$PACK_WORK/tar-check/usr"
T="$PACK_WORK/scenario" && mkdir "$T"
app="$PACK_WORK/deb-check$LIB"
mkdir -m 700 "$T/pt"
TOR_PT_MANAGED_TRANSPORT_VER=1 TOR_PT_STATE_LOCATION="$T/pt" TOR_PT_CLIENT_TRANSPORTS=webtunnel \
  TOR_PT_EXIT_ON_STDIN_CLOSE=1 timeout 15 "$app/bin/lyrebird" </dev/null > "$T/pt-handshake"
grep -Fxq 'VERSION 1' "$T/pt-handshake"
grep -Exq 'CMETHOD webtunnel socks5 127\.0\.0\.1:[1-9][0-9]{0,4}' "$T/pt-handshake"
grep -Fxq 'CMETHODS DONE' "$T/pt-handshake"
"$app/grinsight" --check-install
"$WORK/qa-ui" --scenario "$T/out" --host "$app/bin/grinsight-host" --profile "$T/p" --guard-dir "$T/g" | tail -1
tar_app="$PACK_WORK/tar-check$LIB"
"$PACK_WORK/tar-check/usr/bin/$PACKAGE" --check-install
"$WORK/qa-ui" --scenario "$T/tar-out" --host "$tar_app/bin/grinsight-host" --profile "$T/tar-p" --guard-dir "$T/tar-g" | tail -1

artifacts=("$(basename "$DEB")" "$RELEASE_RPM" "$TGZ" PKGBUILD)
(cd "$OUT" && sha256sum -- "${artifacts[@]}" > SHA256SUMS.txt)
PUBLISH=/mnt/c/DHW/dist
mkdir -p -- "$PUBLISH"
DEST=$(mktemp -d "$PUBLISH/linux-$VER-$STAMP.XXXXXXXX")
(cd "$OUT" && cp -- "${artifacts[@]}" SHA256SUMS.txt "$DEST/")
(cd "$DEST" && sha256sum --check SHA256SUMS.txt)
if [[ -n "$release_tree" ]]; then
  (cd "$DEST" && "${record_tool[@]}" record "$VER" linux-x86_64 "${artifacts[@]}")
fi
say "done: $DEST"
