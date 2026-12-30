#!/bin/sh
# Four inert packages are installed as automatic dependencies.
set -eu
umask 022
export SOURCE_DATE_EPOCH=1767225600
cd /effects/repository
for package in handbook-core handbook-fonts handbook-lang handbook-extra; do
    root=/effects/tmp/$package
    mkdir -p "$root/DEBIAN" "$root/opt/handbook"
    cat >"$root/DEBIAN/control" <<EOF
Package: $package
Version: 1
Architecture: all
Maintainer: Test <test@example.invalid>
Description: Test marker
EOF
    echo "$package" >"$root/opt/handbook/$package"
    dpkg-deb --build "$root" "${package}_1_all.deb"
done
apt-ftparchive packages . >Packages
apt-get update
dpkg --install ./handbook-*.deb
apt-mark auto handbook-core handbook-fonts handbook-lang handbook-extra
apt-mark hold handbook-fonts
apt-mark showauto | grep '^handbook-' | sort >/effects/tmp/automatic
test "$(wc -l </effects/tmp/automatic)" = 4
dpkg-query -W >/effects/tmp/versions
