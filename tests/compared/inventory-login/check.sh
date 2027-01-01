#!/bin/sh
# Use one controller with no network. Run Ansible against all three hosts,
# then give each inventory entry to the same play and its exported scenario.
set -eu
cli=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p reference direct exported roles/profile/tasks
mkdir -p roles/profile/templates
cat > roles/profile/templates/name.j2 <<'EOF'
{{ ansible_user | default("no-name") }}
EOF
cat > site.yml <<'EOF'
- hosts: web
  gather_facts: false
  roles: [profile]
  vars:
    profile: "{{ home }}/.profile"
    owner: "{{ ansible_user }}"
    home: "/home/{{ owner }}"
  tasks:
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}.indirect"
        content: "{{ owner | default('unset') }}"
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}.path"
        content: "{{ profile | default('/tmp/unused') }}"
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}.home"
        content: "{{ home }}"
      when: home is defined
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}.txt"
        content: "{{ ansible_user | default('unset') }}:{{ ansible_ssh_user | default('unset') }}"
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}-{{ ansible_user }}"
        content: selected
      when: ansible_ssh_user is defined
    - copy:
        dest: "{{ out }}/{{ inventory_hostname }}.missing"
        content: "no login"
      when: ansible_user is undefined
EOF
cat > roles/profile/tasks/main.yml <<'EOF'
- template:
    src: name.j2
    dest: "{{ out }}/{{ inventory_hostname }}.template"
- copy:
    dest: "{{ out }}/{{ inventory_hostname }}.role"
    content: "{{ ansible_user | default('absent') }}"
EOF
cat > hosts.yml <<'EOF'
web:
  hosts:
    first: {ansible_user: deploy}
    second: {ansible_ssh_user: build}
    third: {}
EOF
ansible-playbook -c local -i hosts.yml site.yml -e "out=$work/reference"
test "$(cat reference/first.txt)" = deploy:deploy
test "$(cat reference/second.txt)" = build:build
test "$(cat reference/third.txt)" = unset:unset
test "$(cat reference/first.path)" = /home/deploy/.profile
test "$(cat reference/second.path)" = /home/build/.profile
test "$(cat reference/third.path)" = /tmp/unused
test "$(cat reference/first.home)" = /home/deploy
test ! -e reference/third.home
test -f reference/first-deploy
test -f reference/second-build
test -f reference/third.missing

for name in first second third; do
    case $name in
        first) login='ansible_user: deploy' ;;
        second) login='ansible_ssh_user: build' ;;
        third) login='' ;;
    esac
    cat > "$name.yml" <<EOF
web:
  hosts:
    $name:
      ansible_connection: local
      $login
EOF
    "$cli" convert site.yml "$name.yml" -o "converted-$name"
    for engine in direct exported; do
        case $engine in
            direct) set -- "$cli" run --inventory "$name.yml" --allow-local-inventory site.yml ;;
            exported) set -- "$cli" run "converted-$name/site.rcl" --args-file "converted-$name/$name.args.yaml" ;;
        esac
        "$@" --dry-run --out "$work/$engine"
        test ! -f "$work/$engine/$name.txt"
        "$@" --out "$work/$engine"
        "$@" --out "$work/$engine" >repeat 2>&1
        grep -Eq '(^| )0 changed,' repeat || { cat repeat; exit 1; }
    done
done
diff -r reference direct
diff -r reference exported

# An unguarded read must fail before it can create a file for a made-up user.
cat > required.yml <<'EOF'
- hosts: web
  gather_facts: false
  tasks:
    - copy:
        dest: "{{ out }}/profile-{{ ansible_user }}"
        content: selected
EOF
"$cli" convert required.yml third.yml -o required
for engine in ansible direct exported; do
    out="$work/$engine-missing"
    mkdir "$out"
    case $engine in
        ansible) set -- ansible-playbook -c local -i third.yml required.yml -e "out=$out" ;;
        direct) set -- "$cli" run --inventory third.yml --allow-local-inventory required.yml --out "$out" ;;
        exported) set -- "$cli" run required/required.rcl --args-file required/third.args.yaml --out "$out" ;;
    esac
    check=--dry-run
    if [ "$engine" = ansible ]; then check=--check; fi
    for phase in preview apply; do
        flag=
        if [ "$phase" = preview ]; then flag=$check; fi
        if "$@" $flag >log 2>&1 || ! grep -q ansible_user log || [ -n "$(ls -A "$out")" ]; then
            cat log
            exit 1
        fi
    done
done
echo 'The inventory login, both defaults, guards and missing values agree on all hosts'
