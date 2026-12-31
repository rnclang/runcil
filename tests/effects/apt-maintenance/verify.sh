#!/bin/sh
# A permissive local policy must not turn a removal into extra changes.
set -eu
cd /effects/repository
export LANG=C LC_ALL=C DEBIAN_FRONTEND=noninteractive RUNCIL_HISTORY=off
log=/effects/tmp/remove.log
cat >/etc/apt/apt.conf.d/99-local-behavior <<'APT'
APT::Get::Purge "true";
APT::Get::AutomaticRemove "true";
APT::Get::allow-change-held-packages "true";
APT

check() {
    current=$(dpkg-query -W -f='${db:Status-Status}' -- "$1" 2>/dev/null || echo gone)
    test "$current" = "$2" || { echo "$1: expected $2, got $current"; exit 1; }
    if [ "$2" = gone ]; then
        test ! -f "/etc/$1.conf"
    else
        test "$(cat "/etc/$1.conf")" = "$1"
    fi
}

installed() {
    check charts-tool installed
    check charts-core installed
    check charts-unused installed
}

exercise() {
    echo "hold=$hold purge=$purge autoremove=$auto"
    if apt-mark showhold | grep -q '^charts-tool$'; then
        apt-mark unhold charts-tool >/dev/null
    fi
    dpkg --install ./charts-core.deb ./charts-unused.deb ./new-charts-tool.deb >"$log" 2>&1 || { cat "$log"; exit 1; }
    apt-mark manual charts-tool >/dev/null
    apt-mark auto charts-core charts-unused >/dev/null
    if [ "$hold" = yes ]; then apt-mark hold charts-tool >/dev/null; fi
    installed
    set -- /effects/verify --purge="$purge" --auto="$auto" --no-history
    "$@" --dry-run >"$log" 2>&1 || { cat "$log"; exit 1; }
    grep -q '^planned .* apt\.remove (changed: true)$' "$log" || { cat "$log"; exit 1; }
    installed
    if [ "$hold" = yes ]; then
        if "$@" >"$log" 2>&1; then echo 'changed a held application'; exit 1; fi
        grep -q RCL5101 "$log" || { cat "$log"; exit 1; }
        installed
        apt-mark showhold | grep -q '^charts-tool$'
        return
    fi
    "$@" >"$log" 2>&1 || { cat "$log"; exit 1; }
    grep -q '^true$' "$log" || { cat "$log"; exit 1; }
    expected=config-files
    if [ "$purge" = true ]; then expected=gone; fi
    check charts-tool "$expected"
    if [ "$auto" = false ]; then expected=installed; fi
    check charts-core "$expected"
    check charts-unused "$expected"
    "$@" >"$log" 2>&1 || { cat "$log"; exit 1; }
    grep -q '^false$' "$log" || { cat "$log"; exit 1; }
}

for hold in no yes; do
    for purge in false true; do
        for auto in false true; do
            exercise
        done
    done
done
