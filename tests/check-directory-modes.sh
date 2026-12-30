#!/bin/sh
# Use real directories. A preview must not write, even on a drifted tree.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp tests/compared/shared-dirs/playbook.yml "$work"
cd "$work"
"$runcil" convert playbook.yml -o generated

mode() {
    # BSD stat prints the special bits separately from the low nine.
    got=$(stat -c %a "$1" 2>/dev/null || stat -f %Mp%Lp "$1")
    got=$(printf '%o' "0$got")
    test "$got" = "$2" || { echo "$1: expected $2, got $got" >&2; exit 1; }
}

check() {
    mode "$out/shared" 2770
    mode "$out/shared/drop" 1770
    mode "$out/shared/plain" 750
    mode "$out/team" 3770
    mode "$out/shared/revision" 640
    test "$(cat "$out/shared/revision")" = 'release 1'
}

for entry in playbook.yml generated/playbook.rcl; do
    out=$(mktemp -d "$work/tree.XXXXXXXX")
    "$runcil" build -o program "$entry"
    ./program --out "$out" --dry-run
    test -z "$(ls -A "$out")"
    ./program --out "$out"
    check
    ./program --out "$out" >again 2>&1
    grep -F ' 0 changed,' again

    # Change only the special bits. Numeric chmod can preserve set-group-ID.
    chmod g-s "$out/shared"
    chmod -t "$out/shared/drop"
    chmod g+s "$out/shared/plain"
    chmod g-s "$out/team"
    ./program --out "$out" --dry-run
    mode "$out/shared" 770
    mode "$out/shared/drop" 770
    mode "$out/shared/plain" 2750
    mode "$out/team" 1770
    ./program --out "$out" >repair 2>&1
    grep -F ' 4 changed,' repair
    check
    ./program --out "$out" >again 2>&1
    grep -F ' 0 changed,' again
done
