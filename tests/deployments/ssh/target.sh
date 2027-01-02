#!/bin/sh
# Only capture_ssh.py runs this script, inside a disposable Alpine container.
set -eu
test -f /.dockerenv && test "$PWD" = /case && test "$(id -u)" = 0 || exit 2
test "$(ls /sys/class/net)" = lo
case "$1" in ansible) ;; direct|converted) test -x "/case/$1" ;; *) exit 2;; esac
side=$1
export LC_ALL=C.UTF-8 PYTHONPATH=/opt/reference PYTHONDONTWRITEBYTECODE=1
export ANSIBLE_CONFIG=/case/probe.cfg ANSIBLE_ROLES_PATH=/case/roles
export ANSIBLE_NOCOLOR=1 ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3
umask 022
touch /case/probe.cfg
printf '[discourse]\ntest_server ansible_connection=local\n' >/case/inventory.ini

# Install the pinned packages without contacting any repository.
cd deps
apk add -q --no-network ./*.apk
if [ "$side" = ansible ]; then
    if [ -f /case/controller.tar.gz ]; then
        cd /case
        tar xzf controller.tar.gz
        cd py38
        ln -s site/ansible/cli/scripts/ansible_cli_stub.py ansible-playbook
        cat >python3 <<'PY38'
#!/bin/sh
root=/case/py38
export PYTHONHOME=$root PYTHONPATH=$root/site LOCPATH=$root
exec "$root/gnu/ld-linux-x86-64.so.2" --library-path "$root/gnu" "$root/bin38" "$@"
PY38
        chmod +x python3
        export ANSIBLE_PYTHON_INTERPRETER=/case/py38/python3
    else
        mkdir -p "$PYTHONPATH"
        for wheel in *.whl; do python3 -m zipfile -e "$wheel" "$PYTHONPATH"; done
    fi
    "$ANSIBLE_PYTHON_INTERPRETER" -c 'import ansible, platform; print("controller", ansible.__version__, platform.python_version())'
fi

# A container has not booted. Set up OpenRC and start a real server.
cd /run
mkdir -p openrc
cd openrc
touch softlevel
mkdir -p daemons exclusive failed hotplugged inactive scheduled started starting stopping wasinactive
cd /case
rc-service sshd start >/tmp/start-service 2>&1
trap 'rc-service sshd stop >/dev/null 2>&1 || true' EXIT

pid() {
    read -r p </run/sshd.pid || return 1
    test -d "/proc/$p" || return 1
    printf '%s' "$p"
}

# The two accounts must be the only changes to these tables.
unchanged_rows() {
    grep -vE '^fixture[ab]:' "/etc/$1" >"/tmp/current-$1"
    cmp "/tmp/before-$1" "/tmp/current-$1"
}
for table in passwd group; do cp "/etc/$table" "/tmp/before-$table"; done

state() {
    rc-service sshd status >/dev/null
    /usr/sbin/sshd -t >/tmp/check-config 2>&1
    unchanged_rows passwd
    unchanged_rows group
    echo "state $1"
    for name in fixturea fixtureb; do
        getent passwd "$name" || echo "absent $name"
        getent group "$name" || true
        for f in /home/"$name" /home/"$name"/.ssh /home/"$name"/.ssh/authorized_keys; do
            test ! -L "$f"
            if test -e "$f"; then
                stat -c '%F %a %U %G %n' "$f"
                if test -f "$f"; then sha256sum "$f"; fi
            fi
        done
    done
    test ! -L /etc/ssh/sshd_config
    stat -c '%F %a %U %G %n' /etc/ssh/sshd_config
    sha256sum /etc/ssh/sshd_config
    echo 'service started'
    echo "end state $1"
}

state initial
for ph in preview apply repeat; do
    before=$(pid)
    echo "begin $side $ph"
    if [ "$side" = ansible ]; then
        if [ -f /case/controller.tar.gz ]; then
            set -- "$ANSIBLE_PYTHON_INTERPRETER" /case/py38/ansible-playbook
        else
            set -- python3 -m ansible.cli.playbook
        fi
        set -- "$@" -c local -i /case/inventory.ini playbooks/discourse.yml
        if [ "$ph" = preview ]; then set -- "$@" --check; fi
    else
        set -- "./$side" --no-history --events json
        if [ "$ph" = preview ]; then set -- "$@" --dry-run; fi
    fi
    res=0
    "$@" || res=$?
    echo "status $ph $res"
    test "$res" = 0
    after=$(pid)
    if [ "$before" != "$after" ]; then echo 'service restarted'; else echo 'service unchanged'; fi
    state "$ph"
done
