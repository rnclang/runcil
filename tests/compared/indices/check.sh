#!/bin/sh
# The guard skips the middle item. The last duplicate keeps its position.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$(dirname "$0")/inputs/." "$work/"
cd "$work"
"$runcil" check site.yml
"$runcil" convert site.yml -o export 2>conversion || { cat conversion; exit 1; }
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
            count=2
            if [ "$phase" = repeat ]; then count=0; fi
            grep -F "changed=$count " log
        else
            entry=site.yml
            if [ "$side" = converted ]; then entry=export/site.rcl; fi
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F "Dry run: 5 operations planned, 0 steps unknown" log || { cat log; exit 1; }
            elif [ "$phase" = repeat ]; then
                grep -F ', 0 changed,' log
            else
                grep -F ', 5 changed,' log
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            test "$(find "$out" -type f | wc -l)" -eq 5
            test ! -e "$out/app-1"
            for file in all-0 all-2 app-0 app-2; do
                printf red | cmp - "$out/$file"
            done
            printf blue | cmp - "$out/all-1"
        fi
    done
done

# Both generated names are local even if an outer binding has the same name.
"$runcil" check scope.yml
"$runcil" convert scope.yml -o scoped
"$runcil" check scoped/scope.rcl
for side in ansible direct converted; do
    case "$side" in
        ansible) set -- ansible-playbook -c local -i localhost, scope.yml;;
        direct) set -- "$runcil" run scope.yml;;
        converted) set -- "$runcil" run scoped/scope.rcl;;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    for value in inside-0-red inside-1-blue inside-2-red after-outside; do
        grep -F "$value-preserved" log || { cat log; exit 1; }
    done
done

# The template reads both bindings and an outer value whose name would
# otherwise collide with the generated parameter for the selected element.
"$runcil" check rows.yml
"$runcil" convert rows.yml -o rendered
"$runcil" check rendered/rows.rcl
for side in ansible direct converted; do
    out="$work/$side-rows"
    mkdir "$out"
    case "$side" in
        ansible) set -- ansible-playbook -c local -i localhost, rows.yml -e "{\"out\":\"$out\"}";;
        direct) set -- "$runcil" run rows.yml --out "$out";;
        converted) set -- "$runcil" run rendered/rows.rcl --out "$out";;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    printf 'red:0:outside:red\n' | cmp - "$out/row-0"
    printf 'blue:1:outside:blue\n' | cmp - "$out/row-1"
    printf 'red:2:outside:red\n' | cmp - "$out/row-2"
    "$@" >log 2>&1 || { cat log; exit 1; }
    if [ "$side" = ansible ]; then
        grep -F 'changed=0 ' log
    else
        grep -F ', 0 changed,' log
    fi
done
