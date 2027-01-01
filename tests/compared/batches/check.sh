#!/bin/sh
# A worker limit, an ordered batch and a one-host selection do different work.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME=$work/ansible ANSIBLE_CONFIG=$work/ansible.cfg
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
printf '[web]\nzulu\nalpha\nbeta\n' >hosts.ini
cat >batch.yml <<'YAML'
- hosts: web
  gather_facts: false
  serial: 2
  tasks:
    - debug: {msg: "once-{{ inventory_hostname }}"}
      run_once: true
      register: owner
    - debug: {msg: "used-{{ inventory_hostname }}-{{ owner.msg }}"}
    - fail: {msg: stop}
      when: inventory_hostname == failure
YAML

observe() {
    code=0
    ansible-playbook -c local -i hosts.ini --forks 1 -e "failure=$2" "$1.yml" >log 2>&1 || code=$?
    test "$code" = "$3" || { cat log; exit 1; }
    actual=$(grep -Eo 'used-[a-z]+-once-[a-z]+' log | paste -sd ' ' -)
    test "$actual" = "$4" || { cat log; exit 1; }
}

sed 's/serial: 2/serial: 1/' batch.yml >single.yml
observe single none '0' 'used-zulu-once-zulu used-alpha-once-alpha used-beta-once-beta'
observe single zulu '2' 'used-zulu-once-zulu'
observe batch none '0' 'used-zulu-once-zulu used-alpha-once-zulu used-beta-once-beta'
observe batch zulu '2' 'used-zulu-once-zulu used-alpha-once-zulu used-beta-once-beta'

code=0
"$runcil" convert batch.yml -o output >report 2>&1 || code=$?
test "$code" = 1
for source in report output/batch.rcl; do
    grep -Fq 'serial is not converted' "$source"
    grep -Fq 'run_once is not converted' "$source"
    grep -Fq 'once per batch' "$source"
    if grep -Fq 'run it with --limit' "$source"; then exit 1; fi
done

cat >strategy.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  strategy: free
  pre_tasks:
    - copy: {dest: "{{ out }}/marker", content: touched}
      tags: [publish]
YAML
code=0
"$runcil" check strategy.yml >log 2>&1 || code=$?
test "$code" = 3
grep -Fq 'strategy.yml:3:1: error RCL2110' log
code=0
"$runcil" convert strategy.yml -o blocked >log 2>&1 || code=$?
test "$code" = 1
grep -Fq 'strategy.yml:3: not converted:' log
"$runcil" check blocked/strategy.rcl
for selection in all publish; do
    set --
    if [ "$selection" = publish ]; then set -- --tags publish; fi
    if "$runcil" run blocked/strategy.rcl --out "$work" "$@" >log 2>&1; then exit 1; fi
    grep -Fq 'strategy is not converted' log
    grep -Fq 'strategy.yml:3' log
    test ! -e marker
done

sed '/strategy: free/d' strategy.yml >plain.yml
"$runcil" convert plain.yml -o ok
"$runcil" run ok/plain.rcl --out "$work" --tags publish >log 2>&1
test "$(cat marker)" = touched
echo 'Ansible kept the order and shared each result within its batch. Unsupported scheduling stopped before the first write.'
