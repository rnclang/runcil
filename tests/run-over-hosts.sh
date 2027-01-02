#!/bin/sh
# Runs a scenario over an inventory with `runcil run` on three real SSH
# servers: containers with the server of rnclang/runtime. It shows what the
# scripted machines of the specification cannot. The default SSH check
# can stop the run before any changes. With lazy connections, a local
# step can prepare the host before the first SSH connection.
#
# usage: run-over-hosts.sh runcil runtime directory
#
# runcil is the command, with RUNCIL_TOOLCHAIN set, runtime a checkout of
# rnclang/runtime, and directory an empty directory for the files of the
# test, which stay there. DOCKER is the docker command. The servers listen on
# ports of 127.0.0.1 of the machine of Docker. If that is another machine,
# FORWARD is a command that gets a port and forwards the same port of
# 127.0.0.1 here to it.
set -eu
runcil=$1
servers=$2/crates/rcl-rt/tests/ssh
work=$3
docker=${DOCKER:-docker}
prefix=${PREFIX:-runcil-hosts-$$}
names="web1 web2 db1"
case="the start of the servers"

# The containers go away when they stop.
trap 'for name in $names; do $docker stop -t 1 "$prefix-$name" >/dev/null 2>&1 || true; done' EXIT

fail() {
    echo "run-over-hosts.sh: $case: $1" >&2
    if [ -e "$work/err" ]; then cat "$work/out" "$work/err" >&2; fi
    exit 1
}

mkdir "$work/home" "$work/public"
sh "$servers/keys.sh" "$work/keys"
cp "$work"/keys/*.pub "$work/public"
for name in $names; do
    $docker create --rm --name "$prefix-$name" -p 127.0.0.1::22 -p 127.0.0.1::2222 \
        -e RCL_TEST_SSH_PASSWORD="$(head -c 12 /dev/urandom | base64 | tr -d '/+=')" \
        debian:12 sh /server.sh >/dev/null
    $docker cp "$servers/server.sh" "$prefix-$name:/server.sh"
    $docker cp "$work/public/." "$prefix-$name:/keys"
    $docker start "$prefix-$name" >/dev/null
done
for name in $names; do
    tries=0
    until $docker logs "$prefix-$name" 2>&1 | grep -q 'Server listening'; do
        tries=$((tries + 1))
        [ "$tries" -le 180 ] || fail "$prefix-$name did not start"
        sleep 1
    done
    $docker exec "$prefix-$name" sh -c \
        'echo "rcl ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/rcl'
    port=$($docker port "$prefix-$name" 22/tcp | head -n 1 | sed 's/.*://')
    ${FORWARD:-true} "$port"
    case "$name" in
        web1) port_web1=$port ;;
        web2) port_web2=$port ;;
        db1) port_db1=$port ;;
    esac
done

cat >"$work/site.rcl" <<'EOF'
param text: string
param broken: bool = false
param self: Host

exec ["false"]:
    when: broken

file "/etc/runcil-host", content: "$(self.name) $(text)\n"

exec.read ["id", "-un"] as user

output: user.text
EOF

# hosts text [broken]: writes the inventory. The hosts get text from their
# group or from themselves, and with broken the step of web1 fails.
hosts() {
    cat >"$work/hosts.yaml" <<EOF
defaults:
  user: rcl
groups:
  web: {vars: {text: $1}}
hosts:
  web1: {address: 127.0.0.1, port: $port_web1, groups: [web], vars: {broken: ${2:-false}}}
  web2: {address: 127.0.0.1, port: $port_web2, groups: [web]}
  db1: {address: 127.0.0.1, port: $port_db1, vars: {text: $1}}
EOF
}

# run status [option...]: runs the scenario over the hosts. HOME has the
# known hosts.
run() {
    want=$1
    shift
    status=0
    HOME="$work/home" RUNCIL_CACHE="$work/cache" RUNCIL_HISTORY="$work/records" \
        SSH_AUTH_SOCK='' \
        "$runcil" run --inventory "$work/hosts.yaml" --verify new \
        --identity-file "$work/keys/id_ed25519" --become "$@" \
        "$work/site.rcl" >"$work/out" 2>"$work/err" || status=$?
    [ "$status" = "$want" ] || fail "the status is $status, not $want"
}

# has pattern: a line of the progress fits.
has() {
    grep -Eq -e "$1" "$work/err" || fail "no line fits $1"
}

# content host text: what the scenario wrote on a host.
content() {
    got=$($docker exec "$prefix-$1" cat /etc/runcil-host)
    [ "$got" = "$1 $2" ] || fail "the file of $1 has '$got', not '$1 $2'"
}

case="every host changes, then none"
hosts one
run 0
[ "$(jq -cS . "$work/out")" = '{"db1":"root","web1":"root","web2":"root"}' ] ||
    fail "the output is not that of three hosts"
for name in $names; do
    content "$name" one
    has "^  changed +$name\$"
done
run 0 --verbose
for name in $names; do has "^  unchanged +$name\$"; done
has '^web1: text from the group web, broken from the host$'
has '^db1: text from the host, broken from the default$'

case="a dry run checks the hosts and changes none"
hosts two
run 0 --dry-run
for name in $names; do
    has "^  changed +$name\$"
    content "$name" one
done

case="a value that does not fit stops the run before a host changes"
hosts 7
run 1
has 'RCL6103 InvalidExternalData at .*hosts\.yaml:[0-9]+:[0-9]+$'
for name in $names; do content "$name" one; done

case="a failure on one host starts no further host"
hosts two true
run 1 --forks 1
has '^  changed +db1$'
has '^  failed +web1 \(RCL5101\)$'
has '^  not started +web2$'
has '--limit=web1,web2$'
content db1 two
content web1 one
content web2 one

case="with a failure limit of two, the other hosts run"
hosts three true
run 1 --forks 1 --max-failures 2
has '^  changed +db1$'
has '^  failed +web1 \(RCL5101\)$'
has '^  changed +web2$'
has '--limit=web1$'
content db1 three
content web1 one
content web2 three

case="a one-host batch finishes before another SSH server starts work"
for link in objects merged; do
    RUNCIL_LINK="$link" ssh-agent sh tests/check-ordered-ssh.sh \
        "$runcil" "$work" "$port_web2" "$port_web1" "$port_db1"
done

case="a controller step can run before the first SSH connection"
# Split DOCKER into the command and its context options just once.
set --
set -f
for arg in $docker; do set -- "$@" "$arg"; done
set +f
for link in objects merged; do
    name=web1
    if [ "$link" = merged ]; then name=web2; fi
    port=$($docker port "$prefix-$name" 2222/tcp | head -n 1 | sed 's/.*://')
    ${FORWARD:-true} "$port"
    RUNCIL_LINK="$link" python3 -B tests/check-inventory-connect.py \
        "$runcil" "$work" "$port_db1" "$port" "$@" exec "$prefix-$name" \
        /usr/sbin/sshd -p 2222 -o PidFile=/run/sshd-lazy.pid
done

case="a host that is down stops the run before a host changes"
$docker stop -t 1 "$prefix-db1" >/dev/null
hosts four
run 1
has '^  not reached +db1 \(RCL5301\)$'
has '^  not started +web1$'
has '^  not started +web2$'
has '--limit=db1,web1,web2$'
content web1 one
content web2 three

case="--limit selects the hosts that are up"
run 0 --limit '!db1'
has '^  changed +web1$'
has '^  changed +web2$'
if grep -Eq '^  (changed|not started|not reached) +db1' "$work/err"; then
    fail "the list has a host that is not selected"
fi
content web1 four
content web2 four

case="with a failure limit of two, a host that is down does not stop the others"
hosts five
run 1 --max-failures 2
has '^  not reached +db1 \(RCL5301\)$'
has '^  changed +web1$'
has '^  changed +web2$'
has '--limit=db1$'
content web1 five
content web2 five

# The same servers without db1, as an inventory of Ansible with a playbook.
mkdir -p "$work/ansible/group_vars" "$work/ansible/host_vars" \
    "$work/ansible/roles/page/tasks" "$work/ansible/roles/page/defaults"
cat >"$work/ansible/site.yml" <<'EOF'
- hosts: web:db:!web3
  roles: [page]
  tasks:
    - command: id -un
      register: login
      changed_when: false
    - copy:
        content: "{{ login.stdout }} {{ ansible_user }} {{ rack }}\n"
        dest: /etc/runcil-login
      become: true
EOF
echo 'text: from the role' >"$work/ansible/roles/page/defaults/main.yml"
cat >"$work/ansible/roles/page/tasks/main.yml" <<'EOF'
- copy: {content: "{{ inventory_hostname }} {{ text }}\n", dest: /etc/runcil-host}
  become: true
EOF

# servers [variable]: writes the inventory. The variable is one of web2.
servers() {
    cat >"$work/ansible/hosts" <<EOF
[web]
web1 ansible_port=$port_web1
web2 ansible_port=$port_web2 ${1:-}
web3 ansible_port=1 rack=none

[web:vars]
ansible_host=127.0.0.1
ansible_user=rcl
EOF
}
echo 'text: from the group' >"$work/ansible/group_vars/web.yml"
echo 'rack: a1' >"$work/ansible/host_vars/web1.yml"

# play status [option...]: runs the playbook $book over the hosts.
book=site.yml
play() {
    want=$1
    shift
    status=0
    HOME="$work/home" RUNCIL_CACHE="$work/cache" RUNCIL_HISTORY="$work/records" \
        SSH_AUTH_SOCK='' \
        "$runcil" run --inventory "$work/ansible/hosts" --verify new \
        --identity-file "$work/keys/id_ed25519" "$@" \
        "$work/ansible/$book" >"$work/out" 2>"$work/err" || status=$?
    [ "$status" = "$want" ] || fail "the status is $status, not $want"
}

case="a playbook runs over the hosts of an inventory of Ansible"
servers rack=b2
play 0
has 'site\.yml:1: the inventory has no host and no group db$'
content web1 'from the group'
content web2 'from the group'
for host in 'web1 a1' 'web2 b2'; do
    got=$($docker exec "$prefix-${host% *}" cat /etc/runcil-login)
    [ "$got" = "rcl rcl ${host#* }" ] || fail "the login and the inventory give '$got'"
done
if grep -q web3 "$work/err"; then fail "web3 is not excluded"; fi

case="--user changes the SSH login and keeps the inventory value"
servers 'rack=b2 ansible_user=deploy'
play 0 --limit web2 --user rcl
got=$($docker exec "$prefix-web2" cat /etc/runcil-login)
[ "$got" = "rcl deploy b2" ] || fail "the two logins give '$got'"
servers rack=b2

case="--limit selects from the hosts of the play"
echo 'text: again' >"$work/ansible/group_vars/web.yml"
play 0 --limit web2
content web1 'from the group'
content web2 again

case="a missing value has its place in the inventory of Ansible"
servers
play 1
has 'RCL6103 InvalidExternalData at .*ansible/hosts:3:1$'
content web1 'from the group'

# plays [task]: writes a playbook with three plays. The task is one more of
# the first play.
plays() {
    cat >"$work/ansible/plays.yml" <<EOF
- hosts: web1
  become: true
  tasks:
    - copy: {content: "first play\n", dest: /etc/runcil-login}
${1:-}
- hosts: localhost
  tasks:
    - copy: {content: "{{ inventory_hostname }}\n", dest: $work/here}
- hosts: web1,web2
  become: true
  tasks:
    - copy: {content: "{{ inventory_hostname }} {{ text }}\n", dest: /etc/runcil-host}
EOF
}

case="the plays of a playbook are one run"
book=plays.yml
servers
echo 'text: from three plays' >"$work/ansible/group_vars/web.yml"
plays
play 0
content web1 'from three plays'
content web2 'from three plays'
[ "$(cat "$work/here")" = localhost ] || fail "the local play did not run"
got=$($docker exec "$prefix-web1" cat /etc/runcil-login)
[ "$got" = 'first play' ] || fail "the first play gives '$got'"
for name in localhost web1 web2; do has "^  changed +$name\$"; done
play 0
for name in localhost web1 web2; do has "^  unchanged +$name\$"; done

case="a play on which a host failed is the last one"
echo 'text: after a failure' >"$work/ansible/group_vars/web.yml"
plays '    - command: "false"'
play 1 --limit web
content web1 'from three plays'
content web2 'from three plays'
has '^  failed +web1 \(RCL5101\)$'
has '^  not started +web2$'

case="with a higher limit the later plays run on the other hosts"
play 1 --limit web --max-failures 2
content web1 'from three plays'
content web2 'after a failure'
has '^  failed +web1 \(RCL5101\)$'
has '^  changed +web2$'

case="the failures of all plays count together"
book=limit.yml
cat >"$work/ansible/limit.yml" <<EOF
- hosts: web1,web2
  tasks:
    - command: "test {{ inventory_hostname }} != web1"
- hosts: web1,web2
  tasks:
    - command: "test {{ inventory_hostname }} != web2"
- hosts: localhost
  tasks:
    - copy: {content: "{{ inventory_hostname }}\n", dest: $work/last}
EOF
play 1 --max-failures 2
[ ! -e "$work/last" ] || fail "a play runs after the second failure"
has '^  not started +localhost$'
play 1 --max-failures 3
[ "$(cat "$work/last")" = localhost ] || fail "the last play did not run"
has '^  changed +localhost$'
for name in web1 web2; do has "^  failed +$name \\(RCL5101\\)\$"; done

echo "run-over-hosts.sh: every run behaves as expected"
