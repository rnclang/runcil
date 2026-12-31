#!/bin/sh
# A preview of Runcil must not write to the cache of dnf.
set -eu
cd /effects/case
export LANG=C.UTF-8 TMPDIR=/effects/tmp
log=/effects/tmp/preview.log
state() { find /var/cache/dnf -type f -printf '%P %s %T@\n' | sort; }
if [ "$1" = ansible ]; then
    exit
fi
before=$(state)
/effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
grep -F '0 steps unknown' "$log"
# The package and the file are planned: the refresh does not count as skipped.
grep -F '2 operations planned' "$log"
test "$(state)" = "$before"
test ! -e /usr/bin/tree
test ! -e /srv/refreshed
