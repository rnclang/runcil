#!/bin/sh
# The second application should read the file and skip the update.
set -eu
cmp /etc/apt/sources.list /effects/wanted
printf 'update\n' | cmp - /srv/apt-requests
test -e /srv/refreshed
if [ "$1" = ansible ]; then
    test ! -e /var/lib/apt/runcil-refresh
else
    grep -q '^runcil:apt\.refresh:1 ' /var/lib/apt/runcil-refresh
fi
