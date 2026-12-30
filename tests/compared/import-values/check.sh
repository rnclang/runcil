#!/bin/sh
# Each occurrence gets its own variables, including a nested occurrence.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cp -R "$(dirname "$0")/inputs" "$work/project"
cd "$work/project"
"$runcil" check site.yml
"$runcil" convert site.yml -o "$work/export"
mkdir "$work/expected"
printf '%s\n' 'first upper 8101 False file' >"$work/expected/first"
printf '%s\n' 'second local 8201 True file' >"$work/expected/second"
printf '%s\n' 'third outer 8301 True file' >"$work/expected/third"
printf '%s\n' 'base local 8001 True file' >"$work/expected/base"
printf '%s\n' 'sibling' >"$work/expected/sibling"
test "$(find "$work/export" -name '*.rcl' | wc -l)" -eq 5

trial() {
    "$@" >"$work/log" 2>&1 || { cat "$work/log"; exit 1; }
    if [ "$phase" = repeat ]; then
        grep -Fq "$unchanged" "$work/log" || { cat "$work/log"; exit 1; }
    fi
}

for side in reference direct converted; do
    out="$work/$side"
    mkdir "$out"
    for phase in preview apply repeat; do
        set --
        if [ "$phase" = preview ]; then
            if [ "$side" = reference ]; then set -- --check; else set -- --dry-run; fi
        fi
        unchanged=', 0 changed,'
        case "$side" in
            reference)
                unchanged='changed=0'
                trial ansible-playbook -c local -i localhost, site.yml -e "out=$out" "$@" ;;
            direct)
                trial "$runcil" run site.yml --out "$out" "$@" ;;
            converted)
                for name in leaf leaf_2 leaf_3 leaf_4 site; do
                    trial "$runcil" run "$work/export/$name.rcl" --out "$out" "$@"
                done ;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(find "$out" -mindepth 1 -print -quit)"
        else
            diff -r "$work/expected" "$out"
        fi
    done
    echo "$side applied the five plays in their own scopes and repeated without changes"
done
