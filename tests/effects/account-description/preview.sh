#!/bin/sh
# A preview must show all three description changes and write no account.
set -eu
cd /effects/case
export LANG=C.UTF-8 TMPDIR=/effects/tmp
log=/effects/tmp/preview.log
before=$(sha256sum /etc/passwd /etc/group /etc/shadow)
if [ "$1" = ansible ]; then
    export ANSIBLE_HOME=/effects/tmp/ansible ANSIBLE_LOCAL_TEMP=/effects/tmp/local
    export ANSIBLE_REMOTE_TEMP=/effects/tmp/remote ANSIBLE_NOCOLOR=1
    export ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3 PYTHONDONTWRITEBYTECODE=1
    /opt/ansible/bin/ansible-playbook -i localhost, -c local playbook.yml --check >"$log" 2>&1 ||
        { cat "$log"; exit 1; }
    grep -Eq '^localhost .*changed=3 .*failed=0 ' "$log"
else
    /effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    test "$(grep -c '^planned .* (changed: true)$' "$log")" = 3
    grep -F '0 steps unknown' "$log"
fi
grep -F 'accounts=True True True False' "$log"
test "$(sha256sum /etc/passwd /etc/group /etc/shadow)" = "$before"
