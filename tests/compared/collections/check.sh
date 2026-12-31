#!/bin/sh
# Roles with the names of two collections in one project. Ansible needs them
# in the layout of its search path, and Runcil takes them where they are.
set -eu
runcil=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$here/inputs/." "$work/project"
paths=$work/paths/ansible_collections/fresh
mkdir -p "$paths"
cp -R "$work/project" "$paths/site"
cp -R "$work/project/vendor/base" "$paths/base"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\ncollections_path = %s\n' "$work/paths" >"$ANSIBLE_CONFIG"
# The files below a directory with their modes.
list() {
    (cd "$1" && find . -mindepth 1 | sort | while read -r path; do
        echo "$(stat -c %a "$path" 2>/dev/null || stat -f %Mp%Lp "$path") $path"
    done)
}
cd "$work/project"
book=playbooks/site.yml
# Without the option nothing finds the roles, and the file that Ansible would
# need for its own search is not read.
if "$runcil" check --project-root . "$book" >"$work/log" 2>&1; then
    exit 1
fi
grep -Fq 'the role fresh.site.paint is not in roles/' "$work/log"
set -- --project-root . --collection . --collection vendor/base
"$runcil" check "$@" "$book"
"$runcil" convert "$@" "$book" -o "$work/export"
"$runcil" check "$work/export/site.rcl"

for side in ansible direct converted; do
    out=$work/$side
    mkdir "$out"
    for phase in preview apply repeat; do
        flag=
        case $side-$phase in
            ansible-preview) flag=--check ;;
            *-preview) flag=--dry-run ;;
        esac
        case $side in
            ansible) ansible-playbook -c local -i localhost, \
                "$paths/site/$book" $flag -e "out=$out" ;;
            direct) "$runcil" run "$@" "$book" --out "$out" $flag ;;
            converted) "$runcil" run "$work/export/site.rcl" --out "$out" $flag ;;
        esac >"$work/log" 2>&1 || { cat "$work/log"; exit 1; }
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
            # The preview names every file that the run writes, and no other.
            if [ "$side" != ansible ]; then
                grep -Eq '^Dry run: [1-9][0-9]* operations planned, 0 steps unknown' "$work/log"
                sed -n "s|^ *+++ $out/|./|p" "$work/log" | sort -u >"$work/planned"
                (cd "$work/ansible" && find . -type f | sort) | diff - "$work/planned"
            fi
        else
            test ! -e "$out/wrong"
            diff -r "$work/ansible" "$out"
            list "$work/ansible" >"$work/ansible.list"
            list "$out" | diff "$work/ansible.list" -
        fi
        case $side-$phase in
            ansible-repeat) grep -E 'changed=0 ' "$work/log" ;;
            *-repeat) grep -F ', 0 changed,' "$work/log" ;;
        esac
    done
    echo "$side found the roles of both collections"
done
cat "$work/ansible/site-paint" "$work/ansible/base-paint"
echo
