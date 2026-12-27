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
    for name in target jump alpine; do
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

# A scenario runs on the server itself. Its connection is lost twice, and the
# run goes on: the report has every step once, and attach shows it again.
mkdir "$work/bin"
cat >"$work/ssh_config" <<EOF
Host jump
    Port $RCL_TEST_SSH_PORT
Host alpine
    Port $RCL_TEST_SSH_ALPINE_PORT
Host *
    HostName 127.0.0.1
    User rcl
    IdentityFile $RCL_TEST_SSH_KEYS/id_ed25519
    IdentitiesOnly yes
    StrictHostKeyChecking no
    UserKnownHostsFile $work/known-remote
EOF
printf '#!/bin/sh\nexec "%s" -F "%s" "$@"\n' "$(command -v ssh)" "$work/ssh_config" >"$work/bin/ssh"
chmod +x "$work/bin/ssh"
# The machine gets a copy of the program, so its pattern is not the secret
# itself.
cat >"$work/remote.rcl" <<'EOF'
param name: string
secret token: string

exec.read ["hostname"] as host
exec ["grep", "-qx", "not-a-[r]eal-token"], stdin: token, readOnly: true
exec ["sh", "-c", "until [ -e \"$$0\" ]; do sleep 0.1; done", "/tmp/step-$n"]:
    each: n in ["1", "2", "3", "4"]
    title: "Step $n"
    readOnly: true

output: "$name of $(host.text)"
EOF
# A step ends when the test lets it, so the time that Docker needs for a
# command does not matter.
let_go() {
    $docker exec "$RCL_TEST_SSH_PREFIX-$1" touch "/tmp/step-$2"
}
# Ends every process of the server that holds a connection of the user.
cut_off() {
    $docker exec "$RCL_TEST_SSH_PREFIX-$1" sh -c '
        killed=
        for p in /proc/[0-9]*; do
            if grep -q "^sshd[^ ]*: rcl" "$p/cmdline" 2>/dev/null; then
                kill -9 "${p#/proc/}" && killed=1
            fi
        done
        [ -n "$killed" ]' || fail "no process of $1 holds a connection"
}
wait_for() {
    tries=0
    until grep -q "$1" "$work/err"; do
        tries=$((tries + 1))
        [ "$tries" -lt 600 ] || fail "the report has no line with: $1"
        sleep 0.1
    done
}
steps() {
    for n in 1 2 3 4; do
        [ "$(grep -c "Step $n" "$1")" = 1 ] || fail "the report does not have step $n once"
    done
}
PATH="$work/bin:$PATH"
for server in jump alpine; do
    status=0
    # The shell in the background empties the file later than the test looks
    # into it, and the report of the last server has the same steps.
    : >"$work/err"
    RUNCIL_SECRET_token=not-a-real-token "$runcil" run --remote "$server" \
        "$work/remote.rcl" --name "a b" >"$work/out" 2>"$work/err" &
    run=$!
    let_go "$server" 1
    wait_for "Step 1"
    cut_off "$server"
    wait_for "connected to $server again"
    let_go "$server" 2
    wait_for "Step 2"
    cut_off "$server"
    let_go "$server" 3
    let_go "$server" 4
    wait "$run" || status=$?
    [ "$status" = 0 ] || fail "the run on $server ended with the status $status"
    steps "$work/err"
    host=$($docker exec "$RCL_TEST_SSH_PREFIX-$server" hostname)
    [ "$(cat "$work/out")" = "\"a b of $host\"" ] || fail "the output of the run on $server is wrong"
    grep -q "Success" "$work/err" || fail "the report of the run on $server has no end"
    "$runcil" attach "$server" >"$work/out" 2>"$work/err" || fail "attach does not show the run on $server"
    steps "$work/err"
    # The code 1 says that no file has it, and 2 that grep could not look.
    status=0
    $docker exec "$RCL_TEST_SSH_PREFIX-$server" grep -r -q -s not-a-real-token /home /tmp /var/tmp || status=$?
    [ "$status" = 1 ] || fail "the search for the secret in the files on $server ended with the status $status"
done
echo "run-over-ssh.sh: the scenarios behave as expected"
