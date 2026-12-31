#!/bin/sh
# A preview must not contact a mirror or create a record.
set -eu
cd /effects/case
export LANG=C.UTF-8 TMPDIR=/effects/tmp
log=/effects/tmp/preview.log
before=$(stat -c %y /var/lib/apt/lists)
if [ "$1" = ansible ]; then
    export ANSIBLE_HOME=/effects/tmp/ansible ANSIBLE_LOCAL_TEMP=/effects/tmp/local
    export ANSIBLE_REMOTE_TEMP=/effects/tmp/remote ANSIBLE_NOCOLOR=1
    export ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3 PYTHONDONTWRITEBYTECODE=1
    /opt/ansible/bin/ansible-playbook -i localhost, -c local playbook.yml --check >"$log" 2>&1 ||
        { cat "$log"; exit 1; }
    grep -Eq '^localhost .*changed=0 .*failed=0 ' "$log"
else
    /effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    if grep -F '(changed: true)' "$log"; then exit 1; fi
    grep -F '0 steps unknown' "$log"
fi
grep -F 'current=False zero=False' "$log"
test "$(stat -c %y /var/lib/apt/lists)" = "$before"
test ! -e /var/lib/apt/runcil-refresh
test ! -e /opt/apt-index/requests
