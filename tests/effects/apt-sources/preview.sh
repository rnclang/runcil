#!/bin/sh
# All five source changes and the handler are visible without a write.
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
    grep -Eq '^localhost .*changed=6 .*failed=0 ' "$log"
else
    /effects/program --dry-run --no-history >"$log" 2>&1 || { cat "$log"; exit 1; }
    grep -F '0 steps unknown' "$log"
fi
grep -F 'changes=True,True,True,True,True' "$log"
cd /etc/apt/sources.list.d
sha256sum -c /effects/before
test "$(find . -type f | wc -l)" = 2
test ! -e /srv/repository-installed
test ! -e /srv/apt-requests
test ! -e /var/lib/apt/runcil-refresh
