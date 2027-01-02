#!/bin/sh
# The role only prints a marker. A one-host batch needs no SSH session here.
set -eu
r=$1
d=$(mktemp -d)
cd "$d"
trap 'rm -rf "$d"' EXIT
export ANSIBLE_HOME="$d/home" ANSIBLE_CONFIG="$d/ansible.cfg" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
mkdir -p roles/show/tasks
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-every-{{ inventory_hostname }}'}
  when: inventory_hostname in groups['all']
- debug: {msg: 'hit-outside-{{ inventory_hostname }}'}
  when: inventory_hostname not in groups.all
- debug: {msg: 'hit-wrong-{{ inventory_hostname }}'}
  when: "'all' in group_names"
- debug: {msg: 'hit-single-{{ inventory_hostname }}'}
  when: inventory_hostname in groups.ungrouped
- debug: {msg: 'hit-name-{{ inventory_hostname }}'}
  when: "'ungrouped' in group_names"
- debug: {msg: 'hit-empty-{{ inventory_hostname }}'}
  when: inventory_hostname not in groups.empty
- debug: {msg: 'hit-shadow-{{ inventory_hostname }}'}
  loop: [[elsewhere]]
  loop_control: {loop_var: group_names}
  when: "'web' in group_names"
YML
markers() {
    # A warning about a loop variable may quote the task source.
    sed -nE 's/^[[:space:]]*("msg": ")?(hit-[a-z]+-[a-z]+)"?,?[[:space:]]*$/\2/p' log | paste -sd ' ' -
}
compare() {
    want=$1
    shift
    "$@" >log 2>&1 || { cat log; exit 1; }
    actual=$(markers)
    if test "$want" != "$actual"; then
        echo "expected [$want], got [$actual]"
        cat log
        exit 1
    fi
}
remote() {
    inv=$1
    folder=$2
    want=$3
    shift 3
    "$r" convert site.yml "$inv" -o "$folder"
    compare "$want" ansible-playbook -i "$inv" site.yml "$@"
    compare "$want" "$r" run --inventory "$inv" site.yml "$@"
    compare "$want" "$r" run --inventory "$folder/hosts.yaml" "$folder/site.rcl" "$@"
}

cat >hosts.ini <<'INI'
[web]
zulu
alpha
beta
[empty]
[all:vars]
ansible_user=deploy
ansible_host=127.0.0.1
ansible_port=1
INI
printf '%s\n' '- hosts: web' '  gather_facts: false' '  serial: 1' '  roles: [show]' >site.yml
remote hosts.ini grouped 'hit-every-zulu hit-empty-zulu hit-every-beta hit-empty-beta' --limit beta,zulu

cat >hosts.yml <<'YML'
all:
  hosts: {zulu: {}, alpha: {}}
  vars: {ansible_user: deploy, ansible_host: 127.0.0.1, ansible_port: 1}
  children: {empty: {}}
YML
printf '%s\n' '- hosts: all' '  gather_facts: false' '  serial: 1' '  roles: [show]' >site.yml
remote hosts.yml loose 'hit-every-zulu hit-single-zulu hit-name-zulu hit-empty-zulu hit-every-alpha hit-single-alpha hit-name-alpha hit-empty-alpha'

printf 'zulu ansible_connection=local\n[empty]\n' >hosts.ini
printf '%s\n' '- hosts: all' '  gather_facts: false' '  roles: [show]' >site.yml
"$r" convert site.yml hosts.ini -o here
want='hit-every-zulu hit-single-zulu hit-name-zulu hit-empty-zulu'
compare "$want" ansible-playbook -i hosts.ini site.yml
compare "$want" "$r" run --allow-local-inventory --inventory hosts.ini site.yml
compare "$want" "$r" run --args-file here/hosts.args.yaml here/site.rcl

# An implicit localhost in a multi-play run is not in the inventory.
printf '[web]\nzulu\n[empty]\n[all:vars]\nmark=shared\n' >other.ini
cat >implicit.yml <<'YML'
- hosts: localhost
  gather_facts: false
  roles: [show]
  tasks: [{debug: {msg: 'hit-{{ mark }}-localhost'}}]
- hosts: empty
  gather_facts: false
  tasks: [{debug: {msg: 'hit-unexpected-host'}}]
YML
want='hit-outside-localhost hit-empty-localhost hit-shared-localhost'
compare "$want" ansible-playbook -i other.ini implicit.yml
compare "$want" "$r" run --inventory other.ini implicit.yml

# Only a real group list lets us read membership from the current host.
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-missed-host'}
  vars: {group_names: [renamed]}
  when: "'ungrouped' in group_names"
- debug: {msg: 'hit-custom-host'}
  vars: {group_names: [renamed]}
  when: "'renamed' in group_names"
- debug: {msg: 'hit-actual-host'}
  when: "'ungrouped' in group_names"
YML
want='hit-custom-host hit-actual-host'
compare "$want" ansible-playbook -i hosts.ini site.yml
"$r" convert site.yml hosts.ini -o custom
compare "$want" "$r" run --allow-local-inventory --inventory hosts.ini site.yml
compare "$want" "$r" run --args-file custom/hosts.args.yaml custom/site.rcl

cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-missed-host'}
  when: "'ungrouped' in group_names"
- debug: {msg: 'hit-role-host'}
  when: "'renamed' in group_names"
YML
cat >call.yml <<'YML'
- hosts: all
  gather_facts: false
  roles: [{role: show, group_names: [renamed]}]
YML
compare hit-role-host ansible-playbook -i hosts.ini call.yml
"$r" convert call.yml hosts.ini -o caller
compare hit-role-host "$r" run --allow-local-inventory --inventory hosts.ini call.yml
compare hit-role-host "$r" run --args-file caller/hosts.args.yaml caller/call.rcl

# Calling the same role twice must work in either order. The caller can
# supply a list, or the role can read the group list of the current host.
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-original-host'}
  when: "'ungrouped' in group_names"
- debug: {msg: 'hit-other-host'}
  when: "'renamed' in group_names"
- debug: {msg: 'hit-full-{{ inventory_hostname }}'}
- debug: {msg: 'hit-short-{{ inventory_hostname_short }}'}
YML
original='hit-original-host hit-full-zulu hit-short-zulu'
other='hit-other-host hit-full-elsewhere hit-short-alt'
for first in original other; do
    want="$original $other"
    plain='    - include_role: {name: show}'
    changed='    - include_role: {name: show}
      vars: {group_names: [renamed], inventory_hostname: elsewhere, inventory_hostname_short: alt}'
    if [ "$first" = other ]; then
        want="$other $original"
        set -- "$changed" "$plain"
    else
        set -- "$plain" "$changed"
    fi
    printf '%s\n' '- hosts: all' '  gather_facts: false' '  tasks:' "$@" >repeat.yml
    compare "$want" ansible-playbook -i hosts.ini repeat.yml
    "$r" convert repeat.yml hosts.ini -o "$first"
    compare "$want" "$r" run --allow-local-inventory --inventory hosts.ini repeat.yml
    compare "$want" "$r" run --args-file "$first/hosts.args.yaml" "$first/repeat.rcl"
done

# An explicit play variable wins even when the expression comes first.
printf 'zulu ansible_connection=local\n[all:vars]\ngroup_names=unrelated\n' >vars.ini
cat >later.yml <<'YML'
- hosts: all
  gather_facts: false
  vars:
    keep: "{{ group_names }}"
    group_names: [renamed]
  tasks:
    - debug: {msg: 'hit-forward-host'}
      when: "'renamed' in keep"
YML
compare hit-forward-host ansible-playbook -i vars.ini later.yml
"$r" convert later.yml vars.ini -o forward
compare hit-forward-host "$r" run --allow-local-inventory --inventory vars.ini later.yml
compare hit-forward-host "$r" run --args-file forward/vars.args.yaml forward/later.rcl

# An explicit role argument also wins over a name in the inventory.
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: "hit-list-{{ group_names | join(',') }}"}
  when: "'renamed' in group_names"
YML
cat >caller.yml <<'YML'
- hosts: all
  gather_facts: false
  tasks:
    - include_role: {name: show}
      vars: {group_names: [renamed]}
YML
compare hit-list-renamed ansible-playbook -i vars.ini caller.yml
"$r" convert caller.yml vars.ini -o host-override
compare hit-list-renamed "$r" run --allow-local-inventory --inventory vars.ini caller.yml
compare hit-list-renamed "$r" run --args-file host-override/vars.args.yaml host-override/caller.rcl

cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-missed-host'}
  vars: {inventory_hostname: elsewhere}
  when: inventory_hostname in groups.all
YML
compare "" ansible-playbook -i hosts.ini site.yml
if "$r" convert site.yml hosts.ini -o changed >log 2>&1 || ! grep -q 'inventory_hostname' log; then
    cat log
    exit 1
fi

# A template gets the result of a group test separately from real variables
# whose names happen to look like those of generated parameters.
cat >view.j2 <<'J2'
{% if inventory_hostname in groups.web %}yes{% else %}no{% endif %}-{{ in_web }}
{{ in_web }}-[{% if 'web' in group_names %}yes{% else %}no{% endif %}]
[{% if 'other' not in group_names %}yes{% else %}no{% endif %}]-[{% if 'all' in group_names %}yes{% else %}no{% endif %}]
J2
printf '[web]\nzulu ansible_connection=local\n[other]\n' >web.ini
cat >render.yml <<YML
- hosts: web
  gather_facts: false
  vars: {in_web: independent}
  tasks:
    - template: {src: view.j2, dest: '$d/result'}
YML
printf 'yes-independent\nindependent-[yes]\n[yes]-[no]\n' >want
"$r" convert render.yml web.ini -o view
for side in ansible direct exported; do
    case "$side" in
        ansible) set -- ansible-playbook -i web.ini render.yml ;;
        direct) set -- "$r" run --allow-local-inventory --inventory web.ini render.yml ;;
        exported) set -- "$r" run --args-file view/web.args.yaml view/render.rcl ;;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    cmp want result
    mv result "result-$side"
done

# A loop can shadow the host name. The current host cannot stand in for it.
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-shadow-host'}
  loop: [elsewhere]
  loop_control: {loop_var: inventory_hostname}
  when: inventory_hostname in groups.all
YML
compare "" ansible-playbook -i hosts.ini site.yml
if "$r" convert site.yml hosts.ini -o shadow >log 2>&1 || ! grep -q 'hides inventory_hostname' log; then
    cat log
    exit 1
fi

cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-shadow-host'}
  loop: [{all: [elsewhere]}]
  loop_control: {loop_var: groups}
  when: inventory_hostname in groups.all
YML
compare "" ansible-playbook -i hosts.ini site.yml
if "$r" convert site.yml hosts.ini -o shadow-map >log 2>&1 || ! grep -q 'hides groups' log; then
    cat log
    exit 1
fi

# A missing group must not turn a negative condition into an unconditional step.
cat >roles/show/tasks/main.yml <<'YML'
- debug: {msg: 'hit-wrong-zulu'}
  when: inventory_hostname not in groups.miss
YML
printf '%s\n' '- hosts: localhost' '  gather_facts: false' '  roles: [show]' >alone.yml
for engine in ansible direct convert implicit local; do
    case "$engine" in
        ansible) set -- ansible-playbook -i hosts.ini site.yml ;;
        direct) set -- "$r" run --allow-local-inventory --inventory hosts.ini site.yml ;;
        convert) set -- "$r" convert site.yml hosts.ini -o missing ;;
        implicit) set -- ansible-playbook -i /dev/null alone.yml ;;
        local) set -- "$r" run alone.yml ;;
    esac
    if "$@" >log 2>&1 || ! grep -Fq 'miss' log || test -n "$(markers)"; then
        cat log
        exit 1
    fi
done
