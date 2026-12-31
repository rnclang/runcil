#!/bin/sh
# A dependency and a nested call inherit the playbook's ordered role path.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
mkdir "$work/project"
cd "$work/project"
export ANSIBLE_CONFIG="$PWD/ansible.cfg" ANSIBLE_ROLES_PATH="$PWD/decoy"
printf '[defaults]\nroles_path = decoy\n' >ansible.cfg
mkdir -p site b/parent/meta b/parent/tasks
cat >site/main.yml <<'YAML'
- hosts: localhost
  connection: local
  gather_facts: false
  roles: [parent, extra]
YAML
printf '%s\n' 'dependencies: [child]' >b/parent/meta/main.yml
printf '%s\n' '- include_role: {name: inner}' >b/parent/tasks/main.yml
for root in a b roles decoy site b/parent/roles site/roles; do
    for role in child inner extra; do
        if [ "$root" = site/roles ] && [ "$role" != extra ]; then continue; fi
        if [ "$root/$role" = a/inner ]; then continue; fi
        mkdir -p "$root/$role/tasks"
        printf '%s\n' "- copy: {content: '$root/$role', dest: '{{ out }}/$role', mode: '0600'}" \
            >"$root/$role/tasks/main.yml"
    done
done
mkdir -p decoy/parent/tasks
echo '- fail: {msg: unexpected-ambient-role}' >decoy/parent/tasks/main.yml
for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    set -- --project-root . --role-dir a --role-dir=b site/main.yml
    case $side in
        direct) "$runcil" check "$@" ;;
        converted)
            "$runcil" convert "$@" -o "$work/export"
            cd "$work/export"
            mv "$work/project" "$work/no-sources"
            set -- main.rcl
            "$runcil" check "$@"
            ;;
    esac
    for phase in preview apply repeat; do
        flag=
        changes=3
        if [ "$phase" = repeat ]; then changes=0; fi
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ANSIBLE_ROLES_PATH="$PWD/a:$PWD/b" ansible-playbook -c local -i localhost, \
                site/main.yml -e "out=$out" $flag >"$work/log" ||
                { cat "$work/log"; exit 1; }
            grep -E "changed=$changes .*failed=0" "$work/log"
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            events=
            if [ "$phase" != preview ]; then events=--events=json; fi
            "$runcil" run $events "$@" --out "$out" $flag >"$work/log" 2>&1 ||
                { cat "$work/log"; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F 'Dry run: 3 operations planned, 0 steps unknown' "$work/log" ||
                    { cat "$work/log"; exit 1; }
            else
                # The human summary counts the enclosing calls as well.
                python3 - "$work/log" "$changes" <<'PY'
import json
import sys

with open(sys.argv[1], encoding="utf-8") as log:
    events = [json.loads(line) for line in log if line.startswith("{")]
files = [e["result"] for e in events
         if e["event"] == "finished" and e["operation"] == "file"]
if (len(files) != 3 or any(r["skipped"] or not r["succeeded"] for r in files)
        or sum(r["changed"] for r in files) != int(sys.argv[2])):
    raise SystemExit(f"unexpected file outcomes: {files}")
PY
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
            continue
        fi
        printf a/child | cmp - "$out/child"
        printf b/inner | cmp - "$out/inner"
        printf site/roles/extra | cmp - "$out/extra"
        test "$(find "$out" -type f | wc -l)" -eq 3
        test "$(find "$out" -type f -perm 0600 | wc -l)" -eq 3
        diff -r "$work/ansible" "$out"
    done
    echo "$side chose the same local roles and repeated unchanged"
done

# Two playbooks can call the same parent from one role directory and
# still see different children in their own roles/ directories.
mkdir "$work/separate"
cd "$work/separate"
printf 'language: 1\n' >runcil.yaml
printf '%s\n' '- import_playbook: red/web.yml' '- import_playbook: blue/db.yml' >site.yml
mkdir -p a/child/tasks b/parent/tasks
printf '%s\n' '- include_role: {name: child}' >b/parent/tasks/main.yml
printf '%s\n' '- fail: {msg: unexpected-global-role}' >a/child/tasks/main.yml
for word in red/web blue/db; do
    color=${word%/*}
    mkdir -p "$color/roles/child/tasks"
    printf '%s\n' "- copy: {dest: '{{ out }}/$color', content: 'selected-$color', mode: '0600'}" \
        >"$color/roles/child/tasks/main.yml"
    printf '%s\n' '- hosts: localhost' '  gather_facts: false' '  roles: [parent]' >"$word.yml"
done
printf '[defaults]\n' >ansible.cfg
export ANSIBLE_CONFIG="$PWD/ansible.cfg"
mkdir reference original generated
set -- --role-dir a --role-dir b site.yml
"$runcil" check "$@"
"$runcil" lint "$@"
"$runcil" doc "$@" >"$work/doc"
"$runcil" convert "$@" -o exported
ANSIBLE_ROLES_PATH="$PWD/a:$PWD/b" ansible-playbook -c local -i localhost, site.yml \
    -e "out=$PWD/reference" >"$work/log" || { cat "$work/log"; exit 1; }
"$runcil" run "$@" --out "$PWD/original"
for name in web db; do
    "$runcil" run "exported/$name.rcl" --out "$PWD/generated"
done
printf selected-red | cmp - reference/red
printf selected-blue | cmp - reference/blue
diff -r reference original
diff -r reference generated
echo 'Each playbook kept its own child through the shared parent'
