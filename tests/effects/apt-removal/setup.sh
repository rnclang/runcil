# Build inert packages on the disposable Debian machine.
set -eu
umask 022
export SOURCE_DATE_EPOCH=1767225600
cd /effects/tmp
for pkg in shelf-v1-dev shelf-v2-dev shelf-v2-doc reader.aux-v1 readerxaux-v1 atlas-tool atlas-helper; do
    mkdir -p "$pkg/DEBIAN" "$pkg/etc"
    cat >"$pkg/DEBIAN/control" <<EOF
Package: $pkg
Version: 1
Architecture: all
Maintainer: Test <dev@example.com>
Description: A single test configuration file
EOF
    if [ "$pkg" = atlas-tool ]; then
        echo 'Depends: atlas-helper' >>"$pkg/DEBIAN/control"
    fi
    echo "/etc/$pkg.conf" >"$pkg/DEBIAN/conffiles"
    echo "$pkg" >"$pkg/etc/$pkg.conf"
    dpkg-deb --build "$pkg"
done
cp ./shelf-*.deb ./reader*.deb ./atlas-*.deb /effects/repository/
cd /effects/repository
apt-ftparchive packages . >Packages
apt-get update
dpkg --install ./shelf-*.deb ./reader*.deb ./atlas-*.deb
dpkg --remove shelf-v2-dev
apt-mark auto atlas-helper
