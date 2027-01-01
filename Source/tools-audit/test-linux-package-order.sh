#!/bin/sh
# Exercise the installed DEB and RPM ordering implementations; does not install any package.
set -eu
export LC_ALL=C
tool=$(dirname "$0")/../package-version.awk
field() { printf 'pub const APP_VERSION: &str = "%s";\n' "$1" | awk -v field="$2" -f "$tool"; }
old_deb='0.4.7A~20261128-0340'
old_version='0.4.7A'
old_revision='0.20261128.0340'
for tag in 0.4.8 0.4.8A 0.4.8Z 0.4.9 0.5.3B 0.5.4 0.5.4A 0.5.5 0.5.6 0.6.1 0.6.2 0.6.3 0.6.4 0.6.5 0.6.5T 0.6.6 0.6.7 0.6.8 0.6.9; do
    deb=$(field "$tag" deb)
    version=$(field "$tag" numeric)
    revision=$(field "$tag" revision)
    dpkg --compare-versions "$old_deb" lt "$deb"
    result=$(rpm --eval "%{lua:print(rpm.vercmp('$old_version','$version'))}")
    if [ "$result" = 0 ]; then
        result=$(rpm --eval "%{lua:print(rpm.vercmp('$old_revision','$revision'))}")
    fi
    [ "$result" -lt 0 ]
    printf 'PASS DEB %s and RPM %s-%s upgrade to %s and %s-%s\n' "$old_deb" "$old_version" "$old_revision" "$deb" "$version" "$revision"
    old_deb=$deb
    old_version=$version
    old_revision=$revision
done

