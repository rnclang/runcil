#!/bin/bash
# Used only by capture_upgrade.py in an empty, offline Debian container.
set -euo pipefail
test -f /.dockerenv && test "$PWD" = /case && test "$(id -u)" = 0 || exit 2
test "$(ls /sys/class/net)" = lo
case "$1" in ansible|direct|converted) side=$1 ;; *) exit 2 ;; esac

export LC_ALL=C.UTF-8 LANG=C.UTF-8 DEBIAN_FRONTEND=noninteractive
export ANSIBLE_NOCOLOR=1 ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3
export RUNCIL_HISTORY=off SOURCE_DATE_EPOCH=1767225600

# Install only the supplied prerequisites. The archive used by the play is
# local and contains no executables or maintainer scripts.
mkdir -p /effects/tmp /effects/repository /tmp/empty
printf 'Dir::Etc::sourcelist "/tmp/isolated.list";\nDir::Etc::sourceparts "/tmp/empty";\n' \
    >/etc/apt/apt.conf.d/99-local-test
: >/tmp/isolated.list
apt-get -y --no-install-recommends install /case/deps/*.deb
dpkg --audit
sudo -n true
/usr/bin/python3 -c "import apt"
python -m pip install --no-index --disable-pip-version-check --find-links=/case/deps ansible-core==2.22.1
printf 'deb [trusted=yes] file:/effects/repository ./\n' >/tmp/isolated.list

# Upgrade the tool, retain its dependency, remove one unused dependency
# and leave a kernel configuration for the play to discover and purge.
cd /effects/tmp
for pkg in linux-image-daily-fixture charts-unused charts-core charts-tool; do
    mkdir -p "$pkg/DEBIAN" "$pkg/etc"
    cat >"$pkg/DEBIAN/control" <<EOF
Package: $pkg
Version: 1
Architecture: all
Maintainer: Test <dev@example.com>
Description: An inert package with a configuration file
EOF
    if [ "$pkg" = charts-tool ]; then
        mkdir "$pkg/opt"
        echo 1 >"$pkg/opt/charts-release"
        echo 'Depends: charts-core' >>"$pkg/DEBIAN/control"
    fi
    echo "/etc/$pkg.conf" >"$pkg/DEBIAN/conffiles"
    echo "$pkg" >"$pkg/etc/$pkg.conf"
    dpkg-deb --build "$pkg"
done
cp ./*.deb /effects/repository/
sed -i 's/^Version: 1$/Version: 2/' charts-tool/DEBIAN/control
echo 2 >charts-tool/opt/charts-release
dpkg-deb --build charts-tool /effects/repository/new-charts-tool.deb
cd /effects/repository
apt-ftparchive packages . >Packages
apt-get update
dpkg --install ./charts-*.deb ./linux-image-daily-fixture.deb
dpkg --remove linux-image-daily-fixture
apt-mark auto charts-core charts-unused

apt-get -q -y --simulate dist-upgrade >/tmp/plan
test "$(grep -c '^Inst ' /tmp/plan)" = 1
grep -q '^Inst charts-tool ' /tmp/plan
if grep -Eq '^(Remv|Purg) ' /tmp/plan; then exit 1; fi
apt-get --simulate -q -y --purge autoremove >/tmp/auto
test "$(grep -c '^Purg ' /tmp/auto)" = 1
grep -q '^Purg charts-unused ' /tmp/auto
test ! -e /var/run/reboot-required

cd /case
printf '[all]\nserver ansible_connection=local\n' >inventory.ini
dpkg-query -W -f='tool ${Package}=${Version}\n' apt python3-apt sudo
ansible-playbook --version
# Record the real apt-get arguments, and index updates through either
# apt-get or python-apt. Neither changes the status of the operation.
cat >/usr/local/bin/apt-get <<'APT'
#!/bin/sh
printf 'apt-get %s\n' "$*" >>/tmp/transactions.log
exec /usr/bin/apt-get "$@"
APT
chmod 755 /usr/local/bin/apt-get
echo 'APT::Update::Pre-Invoke { "echo index-update >>/tmp/transactions.log"; };' >/etc/apt/apt.conf.d/99-log-refresh
hash -r

state() {
    # The fresh regular index satisfies the age test. Only the unconditional
    # update in the upgrade runs, so there is no private refresh record.
    test ! -e /var/lib/apt/runcil-refresh
    test ! -L /var/lib/apt/runcil-refresh
    printf 'begin state %s\n' "$1"
    dpkg-query -W -f='pkg ${Package} ${Version} ${db:Status-Status} ${db:Status-Want}\n' | LC_ALL=C sort
    apt-mark showauto | LC_ALL=C sort
    for f in /etc/charts-{unused,tool,core}.conf /etc/linux-image-daily-fixture.conf \
             /opt/charts-release /var/run/reboot-required; do
        test ! -L "$f"
        if [ -f "$f" ]; then
            stat -c '%n %u %g %a %s' "$f"
            sha256sum "$f"
        else
            test ! -e "$f"
            echo "absent $f"
        fi
    done
    find /var/lib/apt/lists -maxdepth 1 -type l -printf 'link %p %l\n' | LC_ALL=C sort
    find /var/lib/apt/lists -maxdepth 1 -type f ! -name lock -exec sha256sum {} + | LC_ALL=C sort
    printf 'end state %s\n' "$1"
}

state initial
for phase in preview apply repeat; do
    : >/tmp/transactions.log
    printf 'begin %s %s\n' "$side" "$phase"
    if [ "$side" = ansible ]; then
        set -- ansible-playbook -c local -i inventory.ini upgrade.yml
        if [ "$phase" = preview ]; then set -- "$@" --check; fi
    else
        set -- "./$side" --no-history
        if [ "$phase" = preview ]; then set -- "$@" --dry-run; fi
    fi
    result=0
    "$@" || result=$?
    cat /tmp/transactions.log
    echo "status $phase $result"
    test "$result" = 0
    state "$phase"
done
