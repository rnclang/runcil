#!/bin/sh
# Converts the playbooks of tests/converted/, builds the scenarios and runs
# each of them in a container of its own. The files that a scenario leaves
# below /srv have to be those of expected/, with the modes of the file modes.
# People wrote the expected files after the documentation of Ansible: nothing
# here runs Ansible.
#
# At the end a run reads the inventories that the tests of convert expect.
#
# usage: run-converted.sh runcil target
#
# runcil is the command, with RUNCIL_TOOLCHAIN set, and target the build
# target of the containers, such as linux/amd64. DOCKER is the docker command.
set -eu
runcil=$1
target=$2
docker=${DOCKER:-docker}
image=${RUNCIL_TEST_IMAGE:-debian:12-slim}
cases=$(cd "$(dirname "$0")/converted" && pwd)
work=$(mktemp -d)
container=runcil-converted-$$
cleanup() {
    $docker rm -f "$container" >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT

fail() {
    echo "run-converted.sh: $1" >&2
    exit 1
}

count=0
for case in "$cases"/*/; do
    case=${case%/}
    name=${case##*/}
    out=$work/$name
    (cd "$case" && "$runcil" convert playbook.yml -o "$out") ||
        fail "$name: the playbook does not convert as a whole"
    "$runcil" check --os linux "$out/playbook.rcl" || fail "$name: the check fails"
    "$runcil" build --target "$target" -o "$work/$name.program" "$out/playbook.rcl"
    set --
    if [ -f "$case/args" ]; then
        # One word for each option and value.
        # shellcheck disable=SC2046
        set -- $(cat "$case/args")
    fi
    $docker create --name "$container" --hostname web01 --network none \
        --memory 512m --memory-swap 512m --cpus 1 --pids-limit 128 \
        "$image" /program "$@" >/dev/null
    $docker cp "$work/$name.program" "$container:/program"
    $docker start --attach "$container" || {
        cat "$out/playbook.rcl" >&2
        fail "$name: the scenario fails"
    }
    mkdir "$work/$name.files"
    $docker cp "$container:/srv" "$work/$name.files/"
    $docker rm "$container" >/dev/null
    (cd "$work/$name.files" && find srv -mindepth 2 | sort) | while read -r path; do
        mode=$(stat -c %a "$work/$name.files/$path" 2>/dev/null || stat -f %Lp "$work/$name.files/$path")
        echo "$mode /$path"
    done >"$work/modes"
    diff "$case/modes" "$work/modes" || fail "$name: other modes than expected"
    # Git keeps no empty directory, so only the modes name one.
    find "$work/$name.files/srv" -type d -empty -delete
    diff -r "$case/expected/srv" "$work/$name.files/srv" ||
        fail "$name: other files than expected"
    echo "$name: the converted scenario writes the expected files"
    count=$((count + 1))
done
[ "$count" -ge 3 ] || fail "three playbooks are expected, found $count"

# A run reads the whole inventory before it selects a host. So a limit that
# names nobody checks the file and contacts no machine.
goldens=$(cd "$cases/../../crates/runcil/tests/convert" && pwd)
echo 'message "Converted"' >"$work/site.rcl"
for file in inventory/expected/hosts.yaml inventory-yaml/expected/production.yaml; do
    status=0
    "$runcil" run --inventory "$goldens/$file" --limit no-such-host "$work/site.rcl" \
        >"$work/run" 2>&1 || status=$?
    if [ "$status" -ne 2 ] || ! grep -q no-such-host "$work/run"; then
        cat "$work/run" >&2
        fail "$file: a run does not accept the inventory"
    fi
    echo "$file: a run reads the converted inventory"
done
