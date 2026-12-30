#!/bin/sh
# A preview plans the upgrade and both removals with no changes to the host.
set -eu
cd /effects/case
export LANG=C.UTF-8 TMPDIR=/effects/tmp
log=/effects/tmp/preview.log
if [ "$1" = ansible ]; then
    export ANSIBLE_HOME=/effects/tmp/ansible ANSIBLE_LOCAL_TEMP=/effects/tmp/local
    export ANSIBLE_REMOTE_TEMP=/effects/tmp/remote ANSIBLE_NOCOLOR=1
    export ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3 PYTHONDONTWRITEBYTECODE=1
    /opt/ansible/bin/ansible-playbook -i localhost, -c local playbook.yml --check >"$log" 2>&1 ||
        { cat "$log"; exit 1; }
    cat "$log"
    grep -Eq '^localhost .*changed=3 .*failed=0 .*skipped=0 ' "$log"
else
    /effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    cat "$log"
    grep -q '^planned .* package\.upgrade: .* (changed: true)$' "$log"
    grep -q '^planned .* apt\.remove: .* (changed: true)$' "$log"
    grep -q '^planned .* apt\.removeUnused: .* (changed: true)$' "$log"
    grep -q '^Dry run: 3 operations planned, 0 steps unknown$' "$log"
fi
grep -q 'upgrade=True cleanup=True purge=True' "$log"
test "$(cat /opt/charts-release)" = 1
test "$(cat /etc/charts-history.conf)" = charts-history
test "$(dpkg-query -W -f='${db:Status-Status}' -- charts-history)" = config-files
for name in charts-unused charts-core charts-tool; do
    test "$(dpkg-query -W -f='${db:Status-Status}' -- "$name")" = installed
    test "$(cat "/etc/$name.conf")" = "$name"
done
