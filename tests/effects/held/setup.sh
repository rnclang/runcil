# Two local versions, each with a single inert marker file.
set -eu
# dpkg-deb requires a control directory without world write access.
umask 022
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
# A second hold can be released without changing its package.
root=/effects/tmp/handbook-index
mkdir -p "$root/DEBIAN" "$root/opt/handbook-index"
cat >"$root/DEBIAN/control" <<EOF
Package: handbook-index
Version: 1
Architecture: all
Maintainer: Test <test@example.invalid>
Description: Index marker for an isolated test
EOF
echo 1 >"$root/opt/handbook-index/release"
dpkg-deb --build "$root" handbook-index_1_all.deb
apt-ftparchive packages . >Packages
apt-get update
dpkg -i ./handbook_1_all.deb ./handbook-index_1_all.deb
printf 'handbook\thold\nhandbook-index\thold\n' | dpkg --set-selections
