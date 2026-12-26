#!/bin/sh
# Performs run N of a side: ansible-playbook, or the program of the scenario.
# Writes the exit status, the output and the calls to /effects/state/.
#
# With HOST, Ansible works on that machine over SSH.
#
# usage: run.sh ansible|program N [HOST]
set -eu
side=$1
state=/effects/state/$2
: >/effects/calls
export LANG=C.UTF-8 TMPDIR=/effects/tmp
status=0
if [ "$side" = ansible ]; then
    export ANSIBLE_HOME=/effects/tmp/ansible ANSIBLE_LOCAL_TEMP=/effects/tmp/local
    export ANSIBLE_REMOTE_TEMP=/effects/tmp/remote ANSIBLE_NOCOLOR=1
    export ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3 PYTHONDONTWRITEBYTECODE=1
    export ANSIBLE_HOST_KEY_CHECKING=False
    if [ $# -gt 2 ]; then
        set -- -i "$3," --user root --private-key /effects/key
    else
        set -- -i localhost, -c local
    fi
    cd /effects/case
    timeout -k 5 300 /opt/ansible/bin/ansible-playbook "$@" \
        playbook.yml >"$state.log" 2>&1 </dev/null || status=$?
else
    cd /
    timeout -k 5 300 /effects/program --events json --no-history \
        >"$state.log" 2>&1 </dev/null || status=$?
    # A control changes something behind the back of the scenario.
    if [ "$2" = 1 ] && [ -f /effects/case/inject.sh ]; then
        sh /effects/case/inject.sh
    fi
fi
echo "$status" >"$state.status"
cp /effects/calls "$state.calls"
