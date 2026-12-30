#!/bin/bash
# Writes the state of this machine to /effects/state/: every path with its
# metadata (N.files), the hash of every regular file (N.hashes), the extended
# attributes (N.attributes), and in lines (N.lines) the packages and, with
# systemd, the units with what they do, and the file systems below /srv.
# xtask/src/effects.rs describes the formats. /effects/ignore names the paths
# that are left out.
#
# usage: snapshot.sh N
set -euo pipefail
out=/effects/state/$1

set -- -false
while read -r path; do
    case $path in /*) set -- "$@" -o -path "$path" ;; esac
done </effects/ignore

find / -xdev \( "$@" \) -prune -o -printf '%y\t%m\t%U\t%G\t%i\t%T@\0%l\0%p\0' >"$out.files"
printf 'end\0' >>"$out.files"
find / -xdev \( "$@" \) -prune -o -type f -print0 >"$out.list"
xargs -0 -r sha256sum -z <"$out.list" >"$out.hashes"
find / -xdev \( "$@" \) -prune -o -print0 >"$out.list"
python3 /effects/attributes.py <"$out.list" >"$out.attributes"
rm "$out.list"

{
    if command -v dpkg-query >/dev/null; then
        dpkg-query --show --showformat 'package ${Package} ${Version} ${db:Status-Status}\n'
        apt-mark showmanual | sed 's/.*/package & is manual/'
        apt-mark showhold | sed 's/.*/package & is held/'
    elif command -v rpm >/dev/null; then
        rpm --query --all --queryformat 'package %{NAME} %{VERSION}-%{RELEASE}\n'
    else
        apk info --verbose | sed 's/^/package /'
    fi
    if [ -d /run/systemd/system ]; then
        systemctl list-unit-files --no-legend --no-pager | awk '{ print "unit", $1, "is", $2 }'
        systemctl list-units --all --plain --no-legend --no-pager --type service,socket,timer |
            awk '{ print "unit", $1, $2, $3, $4 }'
        findmnt --noheadings --raw --output TARGET,FSTYPE,OPTIONS |
            awk '$1 ~ "^/srv/" { print "mount", $0 }'
    fi
} | sort >"$out.lines"
