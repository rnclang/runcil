#!/bin/sh
# The two explicit requests both run, including on an up-to-date machine.
set -eu
test "$(grep -c '^update$' /opt/apt-index/requests)" = "$((2 * $2))"
stat -c '%d:%i %y' /var/lib/apt/lists/*_Packages* | cmp - /effects/initial-list
if [ "$1" = ansible ]; then
    test ! -e /var/lib/apt/runcil-refresh
else
    test "$(stat -c '%a:%h' /var/lib/apt/runcil-refresh)" = 600:1
fi
