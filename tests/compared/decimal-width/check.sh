#!/bin/sh
# The field width counts the sign. Loop positions start at one.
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
"$runcil" check "$work/export/site.rcl"
cat >expected <<'EOF'
slot0001=9001:-9223372036854775808
slot0002=9002:-12786
slot0003=9003:-999
slot0004=9004:-007
slot0005=9005:0000
slot0006=9006:0007
slot0007=9007:0088
slot0008=9008:9999
slot0009=9009:12345
slot0010=9010:9223372036854775807
EOF
for engine in ansible direct converted; do
    out="$work/output-$engine"
    mkdir "$out"
    for phase in preview apply repeat; do
        case $engine in
            ansible) set -- ansible-playbook -c local -i localhost, site.yml -e "out=$out";;
            direct) set -- "$runcil" run site.yml --out "$out";;
            converted) set -- "$runcil" run "$work/export/site.rcl" --out "$out";;
        esac
        changes=2
        if [ "$phase" = preview ]; then
            if [ "$engine" = ansible ]; then set -- "$@" --check; else set -- "$@" --dry-run; fi
        elif [ "$phase" = repeat ]; then
            changes=0
        fi
        "$@" >log 2>&1 || { cat log; exit 1; }
        case $engine:$phase in
            ansible:*) grep -E "changed=$changes .*failed=0" log;;
            *:preview) grep -F 'Dry run: 2 operations planned, 0 steps unknown' log;;
            *) grep -F "$changes changed," log;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            cmp expected "$out/ports"
            printf %s 'port-%-007!-9223372036854775808' | cmp - "$out/service"
        fi
    done
done
