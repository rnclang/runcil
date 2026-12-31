#!/bin/sh
# Each run tries once, reports failure to rescue and restores the original.
set -eu
cmp /etc/apt/sources.list.d/keep.list /effects/wanted
test "$(stat -c %a /etc/apt/sources.list.d/keep.list)" = 644
test ! -e /usr/share/keyrings/missing.gpg
test ! -e /srv/unexpected
test -f /srv/rejected
test "$(grep -c ^update$ /srv/apt-requests)" = "$2"
if [ "$1" = ansible ]; then
    test ! -e /var/lib/apt/runcil-refresh
else
    grep -Fxq 'runcil:apt.refresh:1 pending' /var/lib/apt/runcil-refresh
fi
