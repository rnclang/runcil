#!/bin/sh
# An earlier group orders the same hosts differently. The only machine
# operation writes to the controller's temporary directory. No SSH server.
set -eu
r=$1
d=$(mktemp -d)
cd "$d"
trap 'rm -rf "$d"' EXIT
export ANSIBLE_HOME=$d/home ANSIBLE_CONFIG=$d/ansible.cfg ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
mkdir result
cat >hosts.ini <<INI
[earlier]
beta
alpha
outside
[web]
zulu flavor=silver
alpha flavor=gold
beta flavor=bronze
[all:vars]
ansible_user=deploy
ansible_host=127.0.0.1
ansible_port=1
output=$d/result
INI
mkdir -p roles/show/tasks
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'once-{{ inventory_hostname }}-{{ flavor }}'}
  run_once: true
  tags: [roll]
- fail: {msg: 'planned-stop'}
  when: inventory_hostname == 'alpha'
  tags: [roll]
YML
cat >site.yml <<'YML'
- hosts: web
  gather_facts: false
  serial: 1
  pre_tasks:
    - debug: {msg: 'start-{{ inventory_hostname }}-{{ flavor }}'}
      tags: [roll]
  roles: [show]
  tasks:
    - copy: {dest: '{{ output }}/{{ inventory_hostname }}', content: '{{ flavor }}', mode: '0600'}
      delegate_to: localhost
      notify: marked
      tags: [roll]
  handlers:
    - name: marked
      debug: {msg: 'handled-{{ inventory_hostname }}'}
  post_tasks:
    - debug: {msg: 'end-{{ inventory_hostname }}'}
      tags: [roll]
YML


"$r" convert site.yml hosts.ini -o out >report 2>&1 || { cat report; exit 1; }
if grep -Fq 'sensitive: true' report; then exit 1; fi
"$r" check out/site.rcl
"$r" build out/site.rcl -o rollout

z='start-zulu-silver once-zulu-silver'
a='start-alpha-gold once-alpha-gold'
b='start-beta-bronze once-beta-bronze'
# Passes and failures have different CLI codes in the two tools.
observe() {
    want=$1
    trace=$2
    shift 2
    case "$engine" in
        ansible)
            if test "$want" = 1; then want=2; fi
            set -- ansible-playbook -c local -i hosts.ini site.yml "$@" ;;
        source) set -- "$r" run --inventory hosts.ini site.yml "$@" ;;
        exported) set -- "$r" run --inventory out/hosts.yaml out/site.rcl "$@" ;;
        compiled) set -- ./rollout --inventory out/hosts.yaml "$@" ;;
    esac
    code=0
    "$@" >log 2>&1 || code=$?
    actual=$(grep -Eo '(start|once|handled|end)-[a-z]+(-[a-z]+)?' log | paste -sd ' ' -)
    if test "$code" != "$want" || test "$actual" != "$trace"; then
        echo "$engine expected $want and [$trace], got $code and [$actual]"
        cat log
        exit 1
    fi
}

for engine in ansible source exported compiled; do
    rm -f result/zulu result/alpha result/beta
    preview=--dry-run
    if test "$engine" = ansible; then preview=--check; fi
    observe 1 "$z handled-zulu end-zulu $a" "$preview" --tags roll
    test -z "$(ls -A result)"
    observe 0 "" --skip-tags roll
    test -z "$(ls -A result)"
    observe 1 "$z handled-zulu end-zulu $a" "$preview"
    test -z "$(ls -A result)"
    observe 1 "$z handled-zulu end-zulu $a" --tags roll
    test "$(cat result/zulu)" = silver
    test ! -f result/alpha && test ! -f result/beta
    observe 1 "$z end-zulu $a"
    rm result/zulu
    observe 0 "$z handled-zulu end-zulu $b handled-beta end-beta" --tags roll --limit beta,zulu
    test "$(cat result/beta)" = bronze
    observe 0 "$z end-zulu $b end-beta" --limit beta,zulu
    observe 0 "" --limit outside
    rm result/zulu result/beta
    observe 1 "$a" --limit beta,alpha
    test -z "$(ls -A result)"
done

# A native inventory has already lost the ordering information. A
# different worker or failure limit would change the rollout.
for option in '--inventory out/hosts.yaml' '--inventory hosts.ini --forks 2' '--inventory hosts.ini --max-failures 3'; do
    if "$r" run $option site.yml >log 2>&1; then exit 1; fi
    if grep -Fq 'start-zulu-' log; then exit 1; fi
done

# An extra selected host cannot be silently dropped. Check before the
# first write, including under tag selection.
rm -f result/zulu
awk '{print} /^hosts:$/ {print "  new: {groups: [web], user: deploy}"}' out/hosts.yaml >extra.yaml
if ./rollout --inventory extra.yaml --tags roll >log 2>&1; then exit 1; fi
grep -Fq 'original position or login' log || { cat log; exit 1; }
test -z "$(ls -A result)"
# A role can read a protected value through an embedded parameter.
cat >>roles/show/tasks/main.yml <<'YML'
- debug: {msg: '{{ decision }}'}
  no_log: true
YML
printf 'decision=synthetic-private-batch\n' >>hosts.ini
"$r" convert site.yml hosts.ini -o private >report 2>&1 || { cat report; exit 1; }
grep -Fq 'sensitive: true' report
"$r" build private/site.rcl -o protected
for engine in source exported compiled; do
    case "$engine" in
        source) set -- "$r" run --inventory hosts.ini site.yml ;;
        exported) set -- "$r" run --inventory private/hosts.yaml private/site.rcl ;;
        compiled) set -- ./protected --inventory private/hosts.yaml ;;
    esac
    "$@" --limit zulu --events json >log 2>&1
    test "$(cat result/zulu)" = silver
    if grep -Fq synthetic-private-batch log; then exit 1; fi
    rm result/zulu
done

echo "Ansible and all three Runcil paths agree on ordering, preview, stopping, handlers and repeat."
