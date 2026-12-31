#!/bin/sh
# Compare the actual bits on disk, including the sticky bit on one directory.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$(dirname "$0")/inputs/." "$work/"
cd "$work"
"$runcil" check site.yml
"$runcil" convert site.yml -o export 2>conversion || { cat conversion; exit 1; }
for msg in "384 means 0o600" "400 means 0o620" "420 means 0o644"; do
    grep -F "numeric mode $msg" conversion
done
test "$(grep -c 'numeric mode' conversion)" = 3
"$runcil" check export/site.rcl
for side in ansible direct converted; do
    out=$work/$side
    mkdir "$out"
    for phase in preview apply repeat; do
        flag=
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml $flag \
                -e "{\"out\":\"$out\"}" >log 2>&1 ||
                { cat log; exit 1; }
            count=7
            if [ "$phase" = repeat ]; then count=0; fi
            grep -F "changed=$count " log
        else
            entry=site.yml
            if [ "$side" = converted ]; then entry=export/site.rcl; fi
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F "Dry run: 7 operations planned, 0 steps unknown" log || { cat log; exit 1; }
            elif [ "$phase" = repeat ]; then
                grep -F ', 0 changed,' log
            else
                grep -F ', 7 changed,' log
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            python3 - "$out" <<'PY'
from pathlib import Path
import stat
import sys

out = Path(sys.argv[1])
expected = dict(private=0o600, ordinary=0o620, octal=0o400, string=0o400,
                inline=0o400, note=0o644, drop=0o1770)
actual = {p.name: stat.S_IMODE(p.lstat().st_mode) for p in out.iterdir()}
assert actual == expected, actual
assert (out / "note").read_bytes() == b"same"
PY
        fi
    done
done
