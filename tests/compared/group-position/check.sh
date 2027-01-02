#!/bin/sh
# A limit may exclude the first host but cannot change its identity.
set -eu
r=$1
d=$(mktemp -d)
cd "$d"
trap 'rm -rf "$d"' EXIT
export ANSIBLE_HOME="$d/home" ANSIBLE_CONFIG="$d/ansible.cfg" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
cat >pool.ini <<'INI'
[web]
zulu
alpha
beta
[leaders]
beta
alpha
zulu
[all:vars]
ansible_user=deploy
ansible_host=127.0.0.1
ansible_port=1
INI
cat >pool.yml <<'YML'
all:
  vars: {ansible_user: deploy, ansible_host: 127.0.0.1, ansible_port: 1}
  children:
    web:
      hosts: {zulu: {}, alpha: {}, beta: {}}
    leaders:
      hosts: {beta: {}, alpha: {}, zulu: {}}
YML
mkdir -p roles/show/tasks
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-start-{{ inventory_hostname }}'}
  when: inventory_hostname == groups['leaders'][0]
- debug: {msg: 'hit-first-{{ inventory_hostname }}'}
  when: groups.leaders | first == inventory_hostname
- debug: {msg: 'hit-end-{{ inventory_hostname }}'}
  when: inventory_hostname == groups.leaders[-1]
- debug: {msg: 'hit-last-{{ inventory_hostname }}'}
  when: groups['leaders'] | last == inventory_hostname
- debug: {msg: 'hit-others-{{ inventory_hostname }}'}
  when: inventory_hostname != groups.leaders[0]
YML
cat >site.yml <<'YML'
- hosts: web
  gather_facts: false
  serial: 1
  roles: [show]
YML
check() {
    want=$1
    shift
    "$@" >log 2>&1 || { cat log; exit 1; }
    actual=$(grep -Eo 'hit-[a-z]+-[a-z]+' log | paste -sd ' ' -)
    if test "$want" != "$actual"; then
        echo "expected [$want], got [$actual]"
        cat log
        exit 1
    fi
}
z='hit-end-zulu hit-last-zulu hit-others-zulu'
a=hit-others-alpha
b='hit-start-beta hit-first-beta'
for ext in ini yml; do
    "$r" convert site.yml "pool.$ext" -o "$ext"
    "$r" check "$ext/site.rcl"
    for engine in ansible direct exported; do
        case "$engine" in
            ansible) set -- ansible-playbook -i "pool.$ext" site.yml ;;
            direct) set -- "$r" run --inventory "pool.$ext" site.yml ;;
            exported) set -- "$r" run --inventory "$ext/pool.yaml" "$ext/site.rcl" ;;
        esac
        check "$z $a $b" "$@"
        check "$z $a" "$@" --limit alpha,zulu
        check "$a" "$@" --limit alpha
    done
done

# A single explicit local host has a known position too. It must still
# require the local opt-in and must never turn into an SSH rollout.
printf '[web]\nzulu ansible_connection=local\n' >one.ini
cat >one.yml <<'YML'
- hosts: web
  gather_facts: false
  tasks:
    - debug: {msg: 'hit-local-{{ inventory_hostname }}'}
      when: inventory_hostname == groups.web[0]
    - debug: {msg: 'hit-only-{{ inventory_hostname }}'}
      when: groups.all | last == inventory_hostname
YML
want='hit-local-zulu hit-only-zulu'
check "$want" ansible-playbook -i one.ini one.yml
if "$r" run --inventory one.ini one.yml >log 2>&1 || grep -q 'hit-local-zulu' log; then
    cat log
    exit 1
fi
grep -Eq -- '--allow-local-inventory|ansible_connection' log || { cat log; exit 1; }
"$r" convert one.yml one.ini -o single
"$r" check single/one.rcl
check "$want" "$r" run --allow-local-inventory --inventory one.ini one.yml
check "$want" "$r" run --args-file single/one.args.yaml single/one.rcl
