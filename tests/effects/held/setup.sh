# Two local versions, each with a single inert marker file.
set -eu
export SOURCE_DATE_EPOCH=1767225600
cd /effects/repository
for release in 1 2; do
    root=/effects/tmp/handbook-$release
    mkdir -p "$root/DEBIAN" "$root/opt/handbook"
    cat >"$root/DEBIAN/control" <<EOF
Package: handbook
Version: $release
Architecture: all
Maintainer: Test <test@example.invalid>
Description: Release marker for an isolated test
EOF
    echo "$release" >"$root/opt/handbook/release"
    dpkg-deb --build "$root" "handbook_${release}_all.deb"
done
apt-ftparchive packages . >Packages
apt-get update
dpkg -i ./handbook_1_all.deb
printf 'handbook\thold\n' | dpkg --set-selections
