# Two packages are automatic. Only one still has a dependent.
set -eu
umask 022
export SOURCE_DATE_EPOCH=1767225600
cd /effects/tmp
for pkg in charts-history charts-unused charts-core charts-tool; do
    mkdir -p "$pkg/DEBIAN" "$pkg/etc"
    cat >"$pkg/DEBIAN/control" <<EOF
Package: $pkg
Version: 1
Architecture: all
Maintainer: Test <dev@example.com>
Description: An inert package with a configuration file
EOF
    if [ "$pkg" = charts-tool ]; then
        mkdir -p "$pkg/opt"
        echo 1 >"$pkg/opt/charts-release"
        echo 'Depends: charts-core' >>"$pkg/DEBIAN/control"
    fi
    echo "/etc/$pkg.conf" >"$pkg/DEBIAN/conffiles"
    echo "$pkg" >"$pkg/etc/$pkg.conf"
    dpkg-deb --build "$pkg"
done
cp ./charts-*.deb /effects/repository/
sed -i 's/^Version: 1$/Version: 2/' charts-tool/DEBIAN/control
echo 2 >charts-tool/opt/charts-release
dpkg-deb --build charts-tool /effects/repository/new-charts-tool.deb
cd /effects/repository
apt-ftparchive packages . >Packages
apt-get update
dpkg --install ./charts-*.deb
dpkg --remove charts-history
apt-mark auto charts-core charts-unused
plan=/effects/tmp/plan
LC_ALL=C apt-get -q -y --simulate dist-upgrade >"$plan"
test "$(grep -c '^Inst ' "$plan")" = 1
grep -q '^Inst charts-tool ' "$plan"
if grep -Eq '^(Remv|Purg) ' "$plan"; then cat "$plan"; exit 1; fi
