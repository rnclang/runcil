#!/bin/sh
# A malformed name after a valid one cannot start a removal.
set -eu
export LC_ALL=C RUNCIL_HISTORY=off
log=/effects/tmp/invalid-selection
before=/effects/tmp/before-removal
dpkg-query -W >"$before"
for selector in '*' 'shelf-v2-doc-**' 'ordinary name' 'x:amd64' 'shelf-v2-doc=2'; do
    for mode in --dry-run ''; do
        if /effects/verify --selector "$selector" $mode >"$log" 2>&1; then
            cat "$log"
            exit 1
        fi
        grep -F 'RCL4005' "$log"
        dpkg-query -W | cmp - "$before"
        test -f /etc/shelf-v2-doc.conf
    done
done
