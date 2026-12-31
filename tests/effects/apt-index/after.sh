#!/bin/sh
# A fresh index must survive another task and a second deployment untouched.
set -eu
printf 'update\n' | cmp - /opt/apt-index/requests
record=/var/lib/apt/runcil-refresh
if [ "$1" = ansible ]; then
    test ! -e "$record"
    exit
fi
test -f "$record"
test ! -L "$record"
test "$(stat -c '%a:%h' "$record")" = 600:1
test "$(wc -l <"$record")" -eq 1
grep -Eq '^runcil:apt\.refresh:1 [0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]{1,9})?Z$' "$record"
state=/effects/tmp/first-refresh
if [ "$2" = 1 ]; then
    stat -c '%i %y' "$record" >"$state"
else
    stat -c '%i %y' "$record" | cmp - "$state"
fi
