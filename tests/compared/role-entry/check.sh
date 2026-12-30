#!/bin/sh
# Select two tasks of one role with different entry files and parameters.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
mkdir "$work/project"
cd "$work/project"
export ANSIBLE_ROLES_PATH="$PWD/roles"
for part in defaults vars tasks handlers templates/server; do mkdir -p "roles/server/$part"; done
cat >site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  tasks:
    - ansible.builtin.import_role: {name: server, tasks_from: prepare}
      vars: {tier: blue}
    - include_role: {name: server, tasks_from: install.yaml}
    - import_role: {name: server, tasks_from: prepare.yml}
      vars: {tier: green}
    - ansible.builtin.include_role: {name: server, tasks_from: skipped}
      when: false
YAML
# Parsing another entry would fail, even though no task selected it.
printf '%s\n' '- invalid: [' >roles/server/tasks/main.yml
printf '%s\n' 'label: service' >roles/server/defaults/main.yml
printf '%s\n' 'revision: current' >roles/server/vars/main.yml
printf '%s\n' '- import_tasks: render.yml' >roles/server/tasks/prepare.yml
cat >roles/server/tasks/render.yml <<'YAML'
- template: {src: "{{ role_name }}/service.j2", dest: "{{ out }}/{{ tier }}", mode: "0640"}
YAML
printf '%s\n' '{{ label }} {{ tier }} {{ revision }}' >roles/server/templates/server/service.j2
cat >roles/server/tasks/install.yaml <<'YAML'
- copy: {content: ready, dest: "{{ out }}/state", mode: "0640"}
  notify: activated
YAML
cat >roles/server/handlers/main.yml <<'YAML'
- name: activated
  copy: {content: active, dest: "{{ out }}/handler", mode: "0640"}
YAML
cat >roles/server/tasks/skipped.yml <<'YAML'
- copy: {content: skipped, dest: "{{ out }}/wrong", mode: "0640"}
YAML

for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    case $side in
        direct)
            "$runcil" check --project-root . site.yml
            entry=site.yml
            ;;
        converted)
            "$runcil" convert --project-root . site.yml -o "$work/export"
            cd "$work/export"
            entry=site.rcl
            "$runcil" check "$entry"
            ;;
    esac
    for phase in preview apply repeat; do
        flag=
        changes=4
        if [ "$phase" = repeat ]; then changes=0; fi
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml -e "out=$out" $flag >"$work/log" ||
                { cat "$work/log"; exit 1; }
            grep -E "changed=$changes .*failed=0" "$work/log"
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run --project-root . "$entry" --out "$out" $flag >"$work/log" 2>&1 ||
                { cat "$work/log"; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F 'Dry run: 4 operations planned, 0 steps unknown' "$work/log" ||
                    { cat "$work/log"; exit 1; }
            elif [ "$phase" = repeat ]; then grep -F ', 0 changed,' "$work/log"; fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
            continue
        fi
        printf 'service blue current\n' | cmp - "$out/blue"
        printf 'service green current\n' | cmp - "$out/green"
        printf 'ready' | cmp - "$out/state"
        printf 'active' | cmp - "$out/handler"
        test "$(find "$out" -type f | wc -l)" -eq 4
        diff -r "$work/ansible" "$out"
    done
    echo "$side chose the named entries and repeated unchanged"
done
