#!/bin/sh
# The lookup drops the child list from its copy of the parent. The filter
# keeps the list. Neither changes the original or the order of the pairs.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cp "$(dirname "$0")"/inputs/* "$work"
cd "$work"
cat >expected <<'EOF'
lookup blue 81 parent=False
lookup blue 80 parent=False
lookup blue 81 parent=False
lookup green 443 parent=False
filter blue 81 parent=True
filter blue 80 parent=True
filter blue 81 parent=True
filter green 443 parent=True
source 3
rule test 22 parent=True
rule test 81 parent=True
EOF
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    entry=site.yml
    if [ "$side" = converted ]; then entry=export/site.rcl; fi
    for phase in preview apply repeat; do
        changes=1
        flag=
        if [ "$phase" = repeat ]; then changes=0; fi
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml -e "out=$out" $flag >log ||
                { cat log; exit 1; }
            grep -E "changed=$changes .*failed=0" log
            sed -n 's/^ *"msg": "\(.*\)"$/\1/p' log >actual
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F 'Dry run: 1 operation planned, 0 steps unknown' log
                grep -Eq '^ *[+]test 81$' log
            else
                grep -F ", $changes changed," log
            fi
            grep -E '^(lookup|filter|source|rule) ' log >actual
        fi
        diff -u expected actual
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            test "$(ls -A "$out")" = test-81
            printf 'test 81\n' | cmp - "$out/test-81"
            python3 - "$out/test-81" <<'PY'
import os
import sys

assert os.stat(sys.argv[1]).st_mode & 0o7777 == 0o600
PY
        fi
    done
done
