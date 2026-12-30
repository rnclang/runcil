#!/bin/sh
# A preview predicts only the upgrade and the release of the index hold.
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
    grep -Eq '^localhost .*changed=2 .*failed=0 .*skipped=2 ' "$log"
else
    /effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    cat "$log"
    test "$(grep -c '^planned .* (changed: true)$' "$log")" = 2
    grep -q '^planned .* apt.install: .* (changed: true)$' "$log"
    grep -q '^planned .* apt.unhold: .* (changed: true)$' "$log"
    # The two commands that verify the selections are skipped in check mode.
    if grep -Eq '^(planned|unknown) .* exec: ' "$log"; then
        exit 1
    fi
    grep -q '^Dry run: 2 operations planned, 0 steps unknown$' "$log"
fi
for name in handbook handbook-index; do
    current=$(dpkg-query --show '--showformat=${db:Status-Status} ${db:Status-Want} ${Version}' -- "$name")
    test "$current" = 'installed hold 1'
    test "$(cat "/opt/$name/release")" = 1
done
