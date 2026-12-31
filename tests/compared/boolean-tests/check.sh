#!/bin/sh
# A false Boolean, zero and a text take different paths in both tasks and handlers.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cp "$(dirname "$0")/inputs/site.yml" "$work/site.yml"
cd "$work"
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl

for engine in ansible direct converted; do
    out="$work/output-$engine"
    mkdir "$out"
    for phase in preview apply repeat; do
        case $engine in
            ansible) set -- ansible-playbook -c local -i localhost, site.yml -e "out=$out";;
            direct) set -- "$runcil" run site.yml --out "$out";;
            converted) set -- "$runcil" run export/site.rcl --out "$out";;
        esac
        case $phase in
            preview)
                changes=1
                selected=preview
                if [ "$engine" = ansible ]; then set -- "$@" --check; else set -- "$@" --dry-run; fi
                ;;
            apply) changes=2; selected=apply;;
            repeat) changes=0; selected=apply;;
        esac
        "$@" >log 2>&1 || { cat log; exit 1; }
        grep -Eo 'select (preview|apply|typed|wrong)' log >actual || { cat log; exit 1; }
        printf 'select %s\nselect typed\n' "$selected" >expected
        diff -u expected actual
        case $engine:$phase in
            ansible:*) grep -E "changed=$changes .*failed=0" log;;
            *:preview) grep -F 'Dry run: 1 operation planned, 0 steps unknown' log;;
            *) grep -F "$changes changed," log;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            printf ready | cmp - "$out/saved"
            printf recorded | cmp - "$out/ack"
        fi
    done
done
