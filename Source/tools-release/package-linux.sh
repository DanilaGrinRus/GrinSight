# Sourced in its own subshell by build-linux.sh for one Linux edition.
# Variables and package paths are selected by the caller. Helpers are shared.
TREE="$PACK_WORK/tree"
mkdir "$TREE"
# Keep the published Flutter package grinsight installable alongside this one.
PACKAGE=grinsight-wallet
LIB=/usr/lib/$PACKAGE
install -D -m755 "$window" "$TREE$LIB/grinsight"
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
if [[ $edition == skia ]]; then cp "$SRC/dist-files/SKIA-LICENSE.txt" "$TREE/usr/share/licenses/$PACKAGE/"; fi
for font in Onest Inter DejaVu WalletCJK; do
  install -m644 "$SRC/ui/app/fonts/LICENSE-$font.txt" "$TREE/usr/share/licenses/$PACKAGE/"
done
printf 'GrinSight\nThe interface is distributed under the GNU General Public License,\nversion 3 only. The text is in /usr/share/licenses/%s/.\n' "$PACKAGE" > "$TREE/usr/share/doc/$PACKAGE/copyright"

# Resolve dependencies in the same distribution as the window.
D="$PACK_WORK/debroot" && cp -a "$TREE" "$D" && mkdir -p "$D/DEBIAN"
printf 'deb\n' > "$D$LIB/update-package-format"
if [[ $edition == compat ]]; then
  DEPS=$(chroot "$OLD" bash -c 'set -e; build_dir=$1; shift; w=$(mktemp -d); trap '\''rm -rf "$w"'\'' EXIT
    cd "$w"; mkdir debian; touch debian/control
    elf=(-e "$build_dir/target/release/fly-ui" -e "$build_dir/target/release/fly-paycore-host")
    for helper in "$@"; do elf+=(-e "$build_dir/target/release/fly-$helper"); done
    dpkg-shlibdeps -O "${elf[@]}" 2>/dev/null' \
    bash "$CHROOT_CACHE" "${helpers[@]}" | sed -n 's/^shlibs:Depends=//p')
else
  # Inspect the actual packaged executables with native package metadata.
  mkdir -p "$PACK_WORK/metadata/debian"
  touch "$PACK_WORK/metadata/debian/control"
  DEPS=$(cd "$PACK_WORK/metadata" || exit 1
    elf=(-e "$D$LIB/grinsight" -e "$D$LIB/bin/grinsight-host")
    for helper in "${helpers[@]}"; do elf+=(-e "$D$LIB/bin/grinsight-$helper"); done
    dpkg-shlibdeps -O "${elf[@]}" | sed -n 's/^shlibs:Depends=//p')
fi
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

rpm_font_requirement=
arch_freetype=freetype2
arch_glibc='glibc>=2.28'
if [[ $edition == skia ]]; then
  arch_glibc='glibc>=2.39'
  # The Skia font manager uses unversioned COLRv1 functions.
  rpm_font_requirement='Requires: (freetype >= 2.12.1 or libfreetype6 >= 2.12.1)'
  arch_freetype='freetype2>=2.12.1'
fi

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
${rpm_font_requirement}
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
cp "$RPM" "$OUT/$RELEASE_RPM"
say "rpm: $RELEASE_RPM"
rpm -qpR "$RPM" 2>/dev/null | grep -v '^rpmlib' | sed 's/^/  requires: /'

# ---- .tar.gz and PKGBUILD (Arch; the archive also works by hand anywhere)
tar -C "$TREE" --owner=0 --group=0 -czf "$OUT/$TGZ" usr
SUM=$(sha256sum "$OUT/$TGZ" | cut -d' ' -f1)
cat > "$OUT/$recipe" <<PKG
# Maintainer: GrinSight
# Installs the GrinSight $edition build from the archive next to this file.
pkgname=$PACKAGE-bin
pkgver=$NUMERIC
pkgrel=$REL
pkgdesc="GrinSight — Grin wallet"
arch=('x86_64')
license=('GPL-3.0-only')
depends=('$arch_glibc' 'gcc-libs' 'fontconfig' '$arch_freetype')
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
say "arch: $TGZ + $recipe"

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
"$WORK/qa-$edition" --scenario "$T/out" --host "$app/bin/grinsight-host" --profile "$T/p" --guard-dir "$T/g" | tail -1
tar_app="$PACK_WORK/tar-check$LIB"
"$PACK_WORK/tar-check/usr/bin/$PACKAGE" --check-install
"$WORK/qa-$edition" --scenario "$T/tar-out" --host "$tar_app/bin/grinsight-host" --profile "$T/tar-p" --guard-dir "$T/tar-g" | tail -1
