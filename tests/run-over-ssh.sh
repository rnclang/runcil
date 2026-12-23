#!/bin/sh
# Runs scenarios with `runcil run` on two real SSH servers: containers of
# rnclang/runtime, the second reachable only through the first. The run cases
# of the specification use scripted machines, so this is the only test that
# opens the sessions of a built program.
#
# usage: run-over-ssh.sh runcil runtime
#
# runcil is the command, with RUNCIL_TOOLCHAIN set, and runtime a checkout of
# rnclang/runtime. DOCKER is the docker command. The program connects to a
# port of 127.0.0.1, so Docker has to run on this machine.
set -eu
runcil=$1
servers=$2/crates/rcl-rt/tests/ssh
docker=${DOCKER:-docker}
work=$(mktemp -d)
RCL_TEST_SSH_PREFIX=${RCL_TEST_SSH_PREFIX:-runcil-ssh-$$}
RCL_TEST_SSH_PASSWORD=$(head -c 12 /dev/urandom | base64 | tr -d '/+=')
export RCL_TEST_SSH_PREFIX RCL_TEST_SSH_PASSWORD
cleanup() {
    for name in target jump; do
        $docker rm -f "$RCL_TEST_SSH_PREFIX-$name" >/dev/null 2>&1 || true
    done
    $docker network rm "$RCL_TEST_SSH_PREFIX" >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT

fail() {
    echo "run-over-ssh.sh: $1" >&2
    cat "$work/out" "$work/err" >&2
    exit 1
}

sh "$servers/keys.sh" "$work/keys"
sh "$servers/start.sh" "$work/keys" >"$work/servers"
. "$work/servers"

# The module works on the machine that its caller gives it, and on a second
# one that the caller binds.
cat >"$work/pair.rcl" <<'EOF'
session other: host

exec.read ["id", "-un"] as here
exec.read ["cat", "/etc/hostname"] as name
other.exec.read ["cat", "/etc/hostname"] as second

output: [here.text, name.text, second.text]
EOF

cat >"$work/main.rcl" <<'EOF'
import "./pair.rcl"

param port: int
param known: string
secret key: string
secret password: string

sessions:
    first: ssh:
        host: "127.0.0.1"
        port: port
        user: "rcl"
        identity: key
        verify: "new"
        knownHosts: known
    second: ssh:
        host: "target"
        user: "rcl"
        identity: key
        verify: "new"
        knownHosts: known
        via: first

group "Write as root" as written:
    sessions:
        root: sudo:
            via: second
            password: password

    on: root

    steps:
        file "/etc/runcil-test", content: "managed\n"
        exec.read ["id", "-un"] as user
        local.exec.read ["id", "-un"] as here

    output: [user.text, here.text]

second.exec.read ["cat", "/etc/runcil-test"] as read

first.pair as names:
    using:
        other: second

second.fs.stream "/etc/runcil-test" as managed
first.file "/tmp/runcil-copy", content: managed.output
first.exec.read ["cat", "/tmp/runcil-copy"] as copied
exec.read ["cat"] as passed, stdin: managed.output

output:
    streamed: [copied.stdout, passed.stdout]
    written: written.output
    read: read.stdout
    user: names.output[0]
    apart: names.output[1] != names.output[2]
EOF

RUNCIL_SECRET_password=$RCL_TEST_SSH_PASSWORD
export RUNCIL_SECRET_password
"$runcil" run "$work/main.rcl" --port "$RCL_TEST_SSH_PORT" \
    --known "$work/known" --secret-file "key=$RCL_TEST_SSH_KEYS/id_ed25519" \
    >"$work/out" 2>"$work/err" || fail "the scenario failed"
want="{\"apart\":true,\"read\":\"managed\\n\",\"streamed\":[\"managed\\n\",\"managed\\n\"],\"user\":\"rcl\",\"written\":[\"root\",\"$(id -un)\"]}"
got=$(jq -cS . "$work/out")
[ "$got" = "$want" ] || fail "expected $want, got $got"

# A machine of another system than the setting os names stops the step before
# anything runs there.
cat >"$work/mac.rcl" <<'EOF'
param port: int
param known: string
secret key: string

sessions:
    mac: ssh:
        host: "127.0.0.1"
        port: port
        user: "rcl"
        identity: key
        verify: "new"
        knownHosts: known
        os: "darwin"

mac.exec "touch /tmp/started"
EOF
if "$runcil" run "$work/mac.rcl" --port "$RCL_TEST_SSH_PORT" \
    --known "$work/known" --secret-file "key=$RCL_TEST_SSH_KEYS/id_ed25519" \
    >"$work/out" 2>"$work/err"; then
    fail "a Linux machine passed for a Mac"
fi
grep -q RCL5307 "$work/err" || fail "the error is not RCL5307"
$docker exec "$RCL_TEST_SSH_PREFIX-jump" test ! -e /tmp/started ||
    fail "the step ran on a machine of another system"

# A dry run of package.upgrade names the packages, and a later step reads
# them.
cat >"$work/upgrade.rcl" <<'EOF'
param port: int
param known: string
secret key: string

sessions:
    server: ssh:
        host: "127.0.0.1"
        port: port
        user: "rcl"
        identity: key
        verify: "new"
        knownHosts: known

server.package.upgrade as up
message "will upgrade: $(join([p.name for p in up.output.upgraded], ' '))"
EOF
simulate="LC_ALL=C apt-get upgrade --with-new-pkgs --simulate"
names=$($docker exec "$RCL_TEST_SSH_PREFIX-jump" sh -c "$simulate" |
    sed -n 's/^Inst \([^ :]*\)[^ ]* \[.*/\1/p' | paste -sd ' ' -)
"$runcil" run "$work/upgrade.rcl" --dry-run --port "$RCL_TEST_SSH_PORT" \
    --known "$work/known" --secret-file "key=$RCL_TEST_SSH_KEYS/id_ed25519" \
    >"$work/out" 2>"$work/err" || fail "the dry run failed"
cat "$work/out" "$work/err" | grep -qxF "will upgrade: $names" ||
    fail "the dry run does not name the packages: $names"
echo "run-over-ssh.sh: the scenarios behave as expected"
