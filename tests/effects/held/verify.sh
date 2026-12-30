#!/bin/sh
# Exercise both permission switches inside the disposable effects machine.
set -eu
cd /effects/repository
test -x /effects/verify
test -f handbook_1_all.deb
test -f handbook_2_all.deb
export LC_ALL=C DEBIAN_FRONTEND=noninteractive RUNCIL_HISTORY=off
log=/effects/version.log

check() {
    actual=$(dpkg-query --show '--showformat=${db:Status-Status} ${db:Status-Want} ${Version}' -- handbook)
    test "$actual" = "installed $1 $2"
    test "$(cat /opt/handbook/release)" = "$2"
}

# A permissive system configuration cannot grant a missing permission.
printf '%s\n' 'APT::Get::allow-downgrades "true";' \
    'APT::Get::allow-change-held-packages "true";' >/etc/apt/apt.conf.d/99-permissive-defaults

exercise() {
    echo "handbook $from -> $to ($lock), held=$held downgrade=$down"
    printf 'handbook\tinstall\n' | dpkg --set-selections
    dpkg -i "./handbook_${from}_all.deb" >"$log" 2>&1 || { cat "$log"; exit 1; }
    printf 'handbook\t%s\n' "$lock" | dpkg --set-selections
    check "$lock" "$from"
    set -- /effects/verify --release "$to" --held="$held" --downgrade="$down"
    "$@" --dry-run
    check "$lock" "$from"
    if { [ "$lock" = hold ] && [ "$held" = false ]; } ||
        { [ "$from" = 2 ] && [ "$down" = false ]; }; then
        if "$@" >"$log" 2>&1; then
            echo "An unauthorized change succeeded" >&2
            exit 1
        fi
        grep -q RCL5101 "$log" || { cat "$log"; exit 1; }
        check "$lock" "$from"
    else
        "$@"
        check install "$to"
        "$@" >"$log" 2>&1 || { cat "$log"; exit 1; }
        grep -q ', 0 changed,' "$log"
        check install "$to"
    fi
}

for from in 1 2; do
    to=$((3 - from))
    for lock in install hold; do
        for held in false true; do
            for down in false true; do
                exercise
            done
        done
    done
done
