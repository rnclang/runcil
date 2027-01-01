#!/bin/sh
# The regular comparison exercises include_role. Changing only that call
# to import_role makes Ansible skip the pending handler of the dependency.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$(dirname "$0")"
cp -R roles playbook.yml "$work/"
cd "$work"
export ANSIBLE_HOME="$work/ansible" ANSIBLE_ROLES_PATH="$work/roles"
for kind in include import; do
    printf -- '- %s_role: {name: service}\n  when: not first\n' "$kind" >roles/wrapper/tasks/main.yml
    mkdir "$kind"
    ansible-playbook -i localhost, -e "out=$work/$kind" playbook.yml >ansible.log 2>&1 ||
        { cat ansible.log; exit 1; }
    test "$(cat "$kind/task")" = configured
done
test "$(cat include/handler)" = restarted
test ! -e import/handler

code=0
"$runcil" check --os linux playbook.yml >report 2>&1 || code=$?
if [ "$code" != 3 ] || ! grep -q 'can replace a handler notified by an earlier call' report; then
    cat report
    exit 1
fi
code=0
"$runcil" convert playbook.yml -o converted >report 2>&1 || code=$?
if [ "$code" != 1 ] || ! grep -q 'can replace a handler notified by an earlier call' report; then
    cat report
    exit 1
fi
