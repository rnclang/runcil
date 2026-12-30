#!/bin/sh
# Only the three explicitly selected packages survive automatic cleanup.
set -eu
export LC_ALL=C
printf '%s\n' handbook-core handbook-fonts handbook-lang >/effects/tmp/wanted
apt-mark showmanual | grep '^handbook-' | sort | cmp - /effects/tmp/wanted
test "$(apt-mark showauto | grep '^handbook-')" = handbook-extra
apt-mark showhold | grep -Fxq handbook-fonts
dpkg-query -W | cmp - /effects/tmp/versions
apt-get --simulate autoremove >/effects/tmp/plan
test "$(awk '$1 == "Remv" && $2 ~ /^handbook-/ {print $2}' /effects/tmp/plan)" = handbook-extra
