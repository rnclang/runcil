#!/bin/sh
# A role and its caller share the package manager seen at play start.
set -eu
runcil=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$here/inputs/." "$work/"
cd "$work"
"$runcil" check --os linux site.yml
"$runcil" convert site.yml -o export 2>conversion || { cat conversion; exit 1; }
"$runcil" check --os linux export/site.rcl
test "$(grep -c '^exec.read ' export/site.rcl)" = 1
grep -F 'stdin: @embed("./generated/package-manager.sh")' export/site.rcl
sh "$here/selection.sh" export/generated/package-manager.sh

# An exported standalone role has no play from which to inherit an observation.
"$runcil" convert roles/worker -o standalone
"$runcil" check --os linux standalone/worker.rcl
grep -Fqx 'param packageManager: string' standalone/worker.rcl
if grep -F 'exec.read' standalone/worker.rcl; then exit 1; fi

# A second play reads afresh, even when both share one embedded script.
cat >two.yml <<'EOF'
- hosts: localhost
  gather_facts: yes
  tasks:
    - template: {src: info.j2, dest: /srv/message}
- hosts: localhost
  gather_facts: yes
  tasks:
    - debug: {msg: "{{ ansible_pkg_mgr }}"}
EOF
printf '%s\n' '{{ ansible_pkg_mgr }} / {{ ansible_facts.pkg_mgr }}' >info.j2
"$runcil" check --os linux two.yml
"$runcil" convert two.yml -o both
for entry in both/two-1.rcl both/two-2.rcl; do
    "$runcil" check --os linux "$entry"
    test "$(grep -c '^exec.read ' "$entry")" = 1
done
cmp export/generated/package-manager.sh both/generated/package-manager.sh

# The real comparison runs on Linux. A Debian host with RPM is ambiguous.
if [ "$(uname -s)" != Linux ]; then exit 0; fi
if [ -e /etc/debian_version ] && [ -e /usr/bin/rpm ]; then
    mkdir protected
    for entry in site.yml export/site.rcl; do
        for flag in --dry-run ""; do
            if "$runcil" run "$entry" --tags packages --out "$PWD/protected" $flag >log 2>&1; then
                cat log
                exit 1
            fi
            grep -F 'APT-RPM' log || { cat log; exit 1; }
            test -z "$(ls -A protected)"
        done
    done
    exit 0
fi
for side in ansible direct converted; do
    out=$work/$side
    mkdir "$out"
    for phase in preview apply repeat; do
        flag=
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml --tags packages $flag \
                -e "{\"out\":\"$out\"}" >log 2>&1 ||
                { cat log; exit 1; }
            count=2
            if [ "$phase" = repeat ]; then count=0; fi
            grep -F "changed=$count " log || { cat log; exit 1; }
        else
            entry=site.yml
            if [ "$side" = converted ]; then entry=export/site.rcl; fi
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" --tags packages $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F 'Dry run: 2 operations planned, 0 steps unknown' log || { cat log; exit 1; }
            elif [ "$phase" = repeat ]; then
                grep -F ', 0 changed,' log || { cat log; exit 1; }
            else
                grep -F 'changed  Save the name selected before the first task' log
                grep -F 'changed  Save the same value seen by the role' log
            fi
        fi
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            test "$(find "$out" -type f | wc -l)" -eq 2
            manager=$(cat "$out/role")
            case "$manager" in
                apt) kind=deb;;
                dnf|dnf5|pacman|apk|zypper) kind=other;;
                *) exit 1;;
            esac
            printf '%s=%s unchanged' "$manager" "$kind" | cmp - "$out/main"
            if [ "$side" != ansible ]; then diff -r "$work/ansible" "$out"; fi
        fi
    done
done

# The gathered dictionary wins over a role default. A role variable wins
# over the dictionary, including when a name reads it on an earlier line.
mkdir -p roles/show/tasks roles/show/defaults
cat >read.yml <<'YAML'
- hosts: all
  connection: local
  roles: [show]
YAML
cat >roles/show/tasks/main.yml <<'YAML'
- copy:
    dest: "{{ out }}/manager"
    mode: "0600"
    content: "{{ selected }}"
YAML
cat >roles/show/defaults/main.yml <<'YAML'
selected: "{{ ansible_facts.pkg_mgr }}"
ansible_facts: {pkg_mgr: FixtureData}
YAML
mkdir reference
ansible-playbook -c local -i localhost, read.yml -e "out=$work/reference" >log 2>&1 ||
    { cat log; exit 1; }
cmp ansible/role reference/manager
if "$runcil" convert read.yml -o conflict >log 2>&1; then
    echo 'accepted a default that conflicts with gathered facts'
    exit 1
fi
grep -F 'ansible_facts' log | grep -F 'default' || { cat log; exit 1; }

mv roles/show/defaults roles/show/vars
ansible-playbook -c local -i localhost, read.yml -e "out=$work/reference" >log 2>&1 ||
    { cat log; exit 1; }
printf 'FixtureData' | cmp - reference/manager
"$runcil" convert read.yml -o explicit
for entry in read.yml explicit/read.rcl; do
    mkdir result
    "$runcil" run "$entry" --out "$work/result" >log 2>&1 || { cat log; exit 1; }
    cmp reference/manager result/manager
    rm result/manager
    rmdir result
done
