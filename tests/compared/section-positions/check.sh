#!/bin/sh
# Number the resulting list, including duplicate entries and empty defaults.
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
1:green:False
2:blue:False
3:blue:True
1:blue,
2:blue,
3:green.
1:x:False
2:x:True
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
        changes=1
        if [ "$phase" = preview ]; then
            if [ "$engine" = ansible ]; then set -- "$@" --check; else set -- "$@" --dry-run; fi
        elif [ "$phase" = repeat ]; then
            changes=0
        fi
        "$@" >log 2>&1 || { cat log; exit 1; }
        case $engine:$phase in
            ansible:*) grep -E "changed=$changes .*failed=0" log;;
            *:preview) grep -F 'Dry run: 1 operation planned, 0 steps unknown' log;;
            *) grep -F "$changes changed," log;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            cmp expected "$out/words"
        fi
    done
done
