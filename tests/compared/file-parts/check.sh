#!/bin/sh
# Compare the two projections, both list directions and an empty interval.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$(dirname "$0")/inputs/." "$work/"
cd "$work"
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
for side in ansible direct converted; do
    out=$work/$side
    mkdir "$out"
    for phase in preview apply repeat; do
        flag=
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml $flag \
                -e "{\"out\":\"$out\", \"path\":\"/tmp/.base.tar.gz\", \"port\":1}" >log 2>&1 ||
                { cat log; exit 1; }
            # Four tasks, one with two items.
            count=4
            if [ "$phase" = repeat ]; then count=0; fi
            grep -F "changed=$count " log
        else
            entry=site.yml
            if [ "$side" = converted ]; then entry=export/site.rcl; fi
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" --path /tmp/.base.tar.gz --port 1 $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F "Dry run: 5 operations planned, 0 steps unknown" log || { cat log; exit 1; }
            elif [ "$phase" = repeat ]; then
                grep -F ', 0 changed,' log
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            test -s "$out/names"
            test -s "$out/indices"
            printf 'ext=.gz numbers=2,4' | cmp - "$out/role"
            printf 'worker 4' | cmp - "$out/worker-4"
            printf 'worker 2' | cmp - "$out/worker-2"
            diff -r "$work/ansible" "$out"
        fi
    done
    echo "$side kept path parts and indices"
done
