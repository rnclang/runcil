#!/bin/sh
# A permission change with identical file bytes must reach the next direct
# run. A previously exported program must keep its original modes.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$(dirname "$0")/inputs/site.yml" "$work/"
cd "$work"
mkdir files templates
printf 'payload\n' >files/tool
printf 'settings for {{ 1 + 1 }}\n' >templates/config.j2
printf 'new\n' >files/another
printf '\000\377\042' >files/blob
chmod 0751 files/tool
chmod 0640 templates/config.j2
chmod 0600 files/another
chmod 0644 files/blob

verify() {
    python3 - "$out" "$1" <<'PY'
from pathlib import Path
from stat import S_IMODE
import sys
out = Path(sys.argv[1])
phase = sys.argv[2]
files = {"untouched": (0o444, b"old")}
if phase != "initial":
    app, config = (0o751, 0o640) if phase == "before" else (0o710, 0o604)
    files.update(app=(app, b"payload\n"), config=(config, b"settings for 2\n"),
                 data=(0o644, b"\x00\xff\x22"))
actual = {p.name: (S_IMODE(p.lstat().st_mode), p.read_bytes()) for p in out.iterdir()}
assert actual == files, actual
PY
}

for pass in before after; do
    if [ "$pass" = before ]; then
        changes=3
        previous=initial
    else
        changes=2
        previous=before
        chmod 0710 files/tool
        chmod 0604 templates/config.j2
        out=$work/converted
        "$runcil" run before/site.rcl --out "$out" >log 2>&1 || { cat log; exit 1; }
        grep -F ', 0 changed,' log
        verify before
    fi
    "$runcil" check site.yml
    "$runcil" convert site.yml -o "$pass" 2>conversion || { cat conversion; exit 1; }
    test "$(grep -c 'captured the source permissions' conversion)" = 4
    "$runcil" check "$pass/site.rcl"
    for engine in ansible direct converted; do
        out="$work/$engine"
        if [ "$pass" = before ]; then
            mkdir "$out"
            printf old >"$out/untouched"
            chmod 0444 "$out/untouched"
        fi
        for phase in preview apply repeat; do
            flag=
            count=$changes
            if [ "$phase" = repeat ]; then count=0; fi
            if [ "$engine" = ansible ]; then
                if [ "$phase" = preview ]; then flag=--check; fi
                ansible-playbook -c local -i localhost, site.yml $flag -e "out=$out" >log 2>&1 ||
                    { cat log; exit 1; }
                grep -F "changed=$count " log
            else
                src=site.yml
                if [ "$engine" = converted ]; then src=$pass/site.rcl; fi
                if [ "$phase" = preview ]; then flag=--dry-run; fi
                "$runcil" run "$src" --out "$out" $flag >log 2>&1 || { cat log; exit 1; }
                if [ "$phase" = preview ]; then
                    grep -F "Dry run: $count operations planned, 0 steps unknown" log || { cat log; exit 1; }
                else
                    grep -F ", $count changed," log || { cat log; exit 1; }
                fi
            fi
            if [ "$phase" = preview ]; then verify "$previous"; else verify "$pass"; fi
        done
        echo "$engine matched the file bytes and permissions for $pass"
    done
done
