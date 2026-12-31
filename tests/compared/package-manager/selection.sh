#!/bin/sh
# Exercise the exported observation with paths rooted under a test directory.
set -eu
probe=$1
root=$PWD/machine
mkdir -p "$root/usr/bin" "$root/run" "$root/sbin"
python3 - "$probe" "$root" >probe.sh <<'PY'
from pathlib import Path
import re
import sys

print(re.sub(r"(?<![A-Za-z0-9])/(?=(usr|sbin|opt|bin|run)/)", lambda _: sys.argv[2] + "/", Path(sys.argv[1]).read_text()))
PY

expect() {
    value=$(sh probe.sh Linux "$1")
    if [ "$value" != "$2" ]; then
        echo "$1 got $value instead of $2" >&2
        exit 1
    fi
}

expect debian apt
expect redhat unknown
expect arch unknown
touch "$root/usr/bin/dnf5"
expect redhat unknown
ln -s dnf5 "$root/usr/bin/dnf"
expect redhat dnf5
touch "$root/usr/bin/microdnf"
expect redhat dnf5
unlink "$root/usr/bin/dnf"
expect redhat dnf
touch "$root/run/ostree-booted"
expect redhat atomic_container
touch "$root/usr/bin/zypper"
expect suse zypper
touch "$root/usr/bin/pacman"
expect arch pacman
touch "$root/sbin/apk"
expect alpine apk
if sh probe.sh Darwin debian || sh probe.sh Linux unknown; then exit 1; fi

# A read of the RPM database can create files even in a dry run.
printf '#!/bin/sh\ntouch queried\n' >"$root/usr/bin/rpm"
chmod 755 "$root/usr/bin/rpm"
if sh probe.sh Linux debian >out 2>diagnostic; then exit 1; fi
test ! -s out
test ! -e queried
grep -F APT-RPM diagnostic
