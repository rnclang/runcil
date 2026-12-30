#!/bin/sh
# Use separate clean directories for each runner. The playbooks also
# check the individual fields that drive the guards.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
cp -R "$(dirname "$0")/inputs/." "$work/"
cd "$work"
"$runcil" convert probe.yml -o probe
"$runcil" convert guards.yml -o guards

run_play() {
    play=$1
    shift
    case "$engine" in
        ansible)
            flag=
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, $flag -e "out=$out enabled=$mode" "$play.yml"
            ;;
        *)
            source=$play.yml
            if [ "$engine" = converted ]; then source=$play/$play.rcl; fi
            flag=
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$source" --out "$out" $flag "$@"
            ;;
    esac
}

for engine in ansible direct converted; do
    out=$work/$engine-out
    mkdir "$out"
    mode=true
    for phase in preview apply repeat; do
        run_play probe >log 2>&1 || { cat log >&2; exit 1; }
        case "$phase" in
            preview)
                grep -F preview-skipped log
                test ! -f "$out/selected"
                if [ "$engine" != ansible ]; then grep -F '0 steps unknown' log; fi
                expected=0
                ;;
            apply)
                grep -F names-written log
                expected=1
                ;;
            repeat) expected=0 ;;
        esac
        if [ "$phase" != preview ]; then test "$(cat "$out/selected")" = alpha,beta; fi
        if [ "$engine" = ansible ]; then
            grep -F "changed=$expected " log
        else
            grep -F " $expected changed," log
        fi
    done
    for phase in preview apply; do
        for mode in false true; do
            run_play guards "--enabled=$mode" >log 2>&1 || { cat log >&2; exit 1; }
            grep -F guard-checked log
        done
    done
done
