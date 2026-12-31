#!/bin/sh
# A later role and a later task read what an earlier role decided.
set -eu
runcil=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$here/inputs/." "$work/"
cd "$work"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
grep -Fqx 'outputs:' export/roles/inspect/inspect.rcl
# Nothing reads this name outside of the role, so it stays there.
if grep -F 'kept_inside:' export/roles/inspect/inspect.rcl | grep -vF '"never an output"'; then
    exit 1
fi

for sample in repair keep; do
    root=$work/$sample
    mkdir "$root"
    case $sample in
        repair) printf 'DEFAULT=2\n' >"$root/settings" ;;
        keep) printf 'DEFAULT=0\n' >"$root/settings" ;;
    esac
    for side in ansible direct converted; do
        out=$work/$sample-$side
        mkdir "$out"
        for phase in preview apply repeat; do
            flag=
            if [ "$side" = ansible ]; then
                [ "$phase" != preview ] || flag=--check
                ansible-playbook -c local -i localhost, site.yml $flag \
                    -e "{\"out\":\"$out\",\"root\":\"$root\"}" >log 2>&1 ||
                    { cat log; exit 1; }
            else
                entry=site.yml
                [ "$side" = direct ] || entry=export/site.rcl
                [ "$phase" != preview ] || flag=--dry-run
                "$runcil" run "$entry" --root "$root" --out "$out" $flag >log 2>&1 ||
                    { cat log; exit 1; }
                # The question in the first role counts as a change on every
                # run where the answer is yes.
                case $phase-$sample in
                    preview-*) grep -F ', 0 steps unknown' log ;;
                    repeat-keep) grep -F ', 0 changed,' log || { cat log; exit 1; } ;;
                esac
            fi
            if [ "$phase" = preview ]; then
                test -z "$(ls -A "$out")"
            else
                test "$(cat "$out/selected")" = "$sample"
                test "$(cat "$out/second")" = second
                test "$(cat "$out/restarted")" = once
                diff -r "$work/$sample-ansible" "$out"
            fi
        done
        echo "$side carried the decision $sample and the values to later roles"
    done
done
cat "$work/repair-ansible/play"
echo
