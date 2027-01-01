#!/bin/sh
# Exercise the native age limit after both deployments have been compared.
set -eu
export LANG=C LC_ALL=C RUNCIL_HISTORY=off
log=/effects/tmp/refresh.log
refresh() {
    /effects/verify --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    grep -Fxq "$1" "$log" || { cat "$log"; exit 1; }
    test "$(grep -c ^update$ /srv/apt-requests)" -eq "$2"
    grep -Fxq 'runcil:apt.refresh:1 uncached' /var/lib/apt/runcil-refresh
}

# Even a fresh stamp cannot make an empty or linked index reusable.
mkdir -p /var/lib/apt/periodic
touch /var/lib/apt/periodic/update-success-stamp
refresh false 2
# Override the image's docker-gzip-indexes setting after it is loaded.
echo 'Acquire::GzipIndexes "false";' >/etc/apt/apt.conf.d/zz-links
# APT can link the uncompressed list when Release supplies its checksum.
(
    cd /effects/repository
    hash=$(sha256sum Packages)
    printf 'Origin: Local\nLabel: Local\nDate: %s\nSHA256:\n %s %s Packages\n' \
        "$(date -Ru)" "${hash%% *}" "$(stat -c %s Packages)" >Release
)
echo 'deb [trusted=yes] file:///effects/repository ./' >/etc/apt/sources.list
refresh true 3
test -n "$(find /var/lib/apt/lists -maxdepth 1 -type l -name '*_Packages' -print -quit)"
refresh false 4
: >/etc/apt/sources.list
refresh true 5
refresh false 6
