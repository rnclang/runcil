#!/bin/sh
# Success leaves no lists. There is no source edit on the second application.
set -eu
test ! -e /etc/apt/sources.list
test -z "$(find /var/lib/apt/lists -maxdepth 1 -name '*_Packages*' -print -quit)"
printf 'update\n' | cmp - /srv/apt-requests
if [ "$1" = ansible ]; then
    test ! -e /var/lib/apt/runcil-refresh
else
    grep -Fxq 'runcil:apt.refresh:1 uncached' /var/lib/apt/runcil-refresh
fi
