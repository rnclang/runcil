#!/bin/sh
# A worker limit does not give a task a first host. Only play selection does.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cat >hosts.yml <<'YAML'
all:
  hosts:
    zebra:
      ansible_connection: local
      port: 443
    alpha:
      ansible_connection: local
      port: 80
YAML
cat >many.yml <<'YAML'
- hosts: all
  gather_facts: false
  connection: local
  tasks:
    - assert: {that: port == 443}
      run_once: true
YAML
ansible-playbook -c local -i hosts.yml many.yml >log
grep -E '^zebra +: .*failed=0' log
if grep -E '^alpha +:' log; then exit 1; fi
if ansible-playbook -c local -i hosts.yml --limit alpha many.yml >log 2>&1; then exit 1; fi
grep -E '^alpha +: .*failed=1' log
code=0
"$runcil" check many.yml >log 2>&1 || code=$?
test "$code" = 3
grep -F 'run_once is not converted' log
code=0
"$runcil" convert many.yml -o unsupported >log 2>&1 || code=$?
test "$code" = 1
grep -F 'run_once is not converted' log
if grep -F 'when: port != 443' unsupported/many.rcl; then exit 1; fi

mkdir -p roles/service/tasks
cat >site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  connection: local
  roles:
    - role: service
      run_once: true
  tasks:
    - block:
        - copy: {content: once, dest: "{{ out }}/marker", mode: "0600"}
      run_once: true
    - copy: {content: per-host, dest: "{{ out }}/ordinary", mode: "0600"}
      run_once: false
YAML
cat >roles/service/tasks/main.yml <<'YAML'
- copy: {content: service, dest: "{{ out }}/service", mode: "0600"}
  run_once: true
YAML
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    entry=site.yml
    if [ "$side" = converted ]; then entry=export/site.rcl; fi
    for phase in preview apply repeat; do
        changes=3
        flag=
        if [ "$phase" = repeat ]; then changes=0; fi
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml -e "out=$out" $flag >log ||
                { cat log; exit 1; }
            grep -E "changed=$changes .*failed=0" log
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F 'Dry run: 3 operations planned, 0 steps unknown' log || { cat log; exit 1; }
            elif [ "$phase" = repeat ]; then
                grep -F ', 0 changed,' log
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            printf once | cmp - "$out/marker"
            printf per-host | cmp - "$out/ordinary"
            printf service | cmp - "$out/service"
            diff -r "$work/ansible" "$out"
        fi
    done
    echo "$side chose the single local host"
done
