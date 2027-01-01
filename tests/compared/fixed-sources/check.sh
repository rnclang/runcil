#!/bin/sh
# One role runs in two imported playbooks with different source directories.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
mkdir "$work/project"
cd "$work/project"
export ANSIBLE_ROLES_PATH="$PWD/roles"
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
mkdir -p blue green roles/server/tasks roles/server/templates/server roles/server/files/server
mkdir -p roles/server/defaults
printf 'greeting: welcome\n' >roles/server/defaults/main.yml
printf 'decoy\n' >roles/server/files/source
printf 'from parent\000\377' >shared.bin
printf 'Greeting for {{ tier }}\n' >roles/server/templates/server/service.j2
printf 'role data\n' >roles/server/files/server/settings
printf '%s\n' '- import_tasks: use.yml' >roles/server/tasks/main.yml
cat >roles/server/tasks/use.yml <<'YAML'
- template: {src: "{{ role_name }}/service.j2", dest: "{{ out }}/{{ tier }}.service", mode: "0640"}
- copy: {src: "{{ role_name }}/settings", dest: "{{ out }}/{{ tier }}.local", mode: "0640"}
- copy: {src: "{{playbook_dir}}/source", dest: "{{ out }}/{{ tier }}.source", mode: "0640"}
- copy: {src: "{{ playbook_dir }}/../shared.bin", dest: "{{ out }}/{{ tier }}.shared", mode: "0640"}
- template: {src: "{{ playbook_dir }}/banner.j2", dest: "{{ out }}/{{ tier }}.banner", mode: "0640"}
YAML
printf 'tier: wrong-directory\n' >local.yml
printf 'tier: shared\nzone: east\n' >common.yml
for color in blue green; do
    printf 'tier: %s\n' "$color" >"$color/local.yml"
    printf 'from %s\n' "$color" >"$color/source"
    printf '{{ greeting }} %s {{ tier }} {{ zone }}\n' "$color" >"$color/banner.j2"
    cat >"$color/$color.yml" <<'YAML'
- hosts: localhost
  gather_facts: false
  vars: {tier: inline, zone: west}
  vars_files:
    - "{{playbook_dir}}/../common.yml"
    - "{{ playbook_dir }}/local.yml"
  roles: [server]
YAML
    echo "- import_playbook: $color/$color.yml" >>entry.yml
done
# The imported playbooks must not find either directory by accident.
mkdir -p server/tasks
printf '%s\n' '- fail: {msg: unexpected-working-directory-role}' >server/tasks/main.yml
for command in check convert; do
    status=0
    case $command in
        check) set -- check --project-root . entry.yml; expected=3 ;;
        convert) set -- convert --project-root . entry.yml -o "$work/missing"; expected=1 ;;
    esac
    "$runcil" "$@" >"$work/report" 2>&1 || status=$?
    test "$status" -eq "$expected"
    grep -Fq -- '--role-dir roles' "$work/report"
done
"$runcil" check --project-root . --role-dir roles entry.yml
"$runcil" convert --project-root . --role-dir roles entry.yml -o "$work/export"
check_phase() {
    case $phase in
        preview)
            grep -F "Dry run: $1 operations planned, 0 steps unknown" "$work/log"
            test "$(grep -c ' file on local (changed: true)' "$work/log")" -eq "$1"
            ;;
        apply) grep -F 'Success: 0 ok,' "$work/log" ;;
        repeat) grep -F ', 0 changed,' "$work/log" ;;
    esac
}

for side in ansible direct converted; do
    out=$work/$side-result
    mkdir "$out"
    if [ "$side" = converted ]; then
        cd "$work/export"
        rm -rf "$work/project"
    fi
    for phase in preview apply repeat; do
        flag=
        changes=5
        if [ "$phase" = repeat ]; then changes=0; fi
        case $side in
            ansible)
                if [ "$phase" = preview ]; then flag=--check; fi
                ansible-playbook -c local -i localhost, entry.yml -e "out=$out" $flag >"$work/log" ||
                    { cat "$work/log"; exit 1; }
                grep -E "changed=$((2 * changes)) .*failed=0" "$work/log"
                ;;
            direct)
                if [ "$phase" = preview ]; then flag=--dry-run; fi
                "$runcil" run --project-root . --role-dir roles entry.yml --out "$out" $flag >"$work/log" 2>&1 ||
                    { cat "$work/log"; exit 1; }
                check_phase 10
                ;;
            converted)
                if [ "$phase" = preview ]; then flag=--dry-run; fi
                for file in blue.rcl green.rcl; do
                    "$runcil" run "$file" --out "$out" $flag >"$work/log" 2>&1 ||
                        { cat "$work/log"; exit 1; }
                    check_phase 5
                done
                ;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
            continue
        fi
        for color in blue green; do
            printf 'from %s\n' "$color" | cmp - "$out/$color.source"
            printf 'from parent\000\377' | cmp - "$out/$color.shared"
            printf 'role data\n' | cmp - "$out/$color.local"
            printf 'Greeting for %s\n' "$color" | cmp - "$out/$color.service"
            printf 'welcome %s %s east\n' "$color" "$color" | cmp - "$out/$color.banner"
        done
        test "$(find "$out" -type f | wc -l)" -eq 10
        diff -r "$work/ansible-result" "$out"
    done
    echo "$side chose the ten source files and repeated unchanged"
done
