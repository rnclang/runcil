#!/bin/sh
# Runs each playbook of tests/effects/ twice with Ansible, and twice as the
# program of its scenario, on machines that start alike. After each run it
# compares everything that the machines have, what the run wrote, the calls of
# the test commands, and the step that failed.
#
# A side is a container of its own, without a network:
#   ansible  ansible-playbook runs playbook.yml
#   runcil   the program of the converted scenario
#   direct   the program that runcil builds from playbook.yml as it is
#
# A case is a directory of tests/effects/:
#   playbook.yml  the playbook, for the hosts all. Every task has a name
#   expect        what Ansible does, so that a case shows its subject
#   known         differences that are known, each with a reason and an issue,
#                 or docs/convert.md if it is described there. One that does
#                 not occur any more is an error
#   report        lines that the report of convert has to have
#   commands      names of commands that only note how they are called. A
#                 program bin/NAME of the case runs after the note
#   setup.sh      prepares each machine before the first run
#   times         paths whose modification time counts
#   www           files that a server on 127.0.0.1:8080 of the machine has. A
#                 request is a call, such as `GET /tool 200`
#   no-direct     why the playbook does not run as it is
#   inject.sh     for a control: it changes the sides of Runcil after run 1, and
#                 known names what the comparison has to find
#
# usage: compare-effects.sh runcil [case...]
#
# runcil is the command as a full path, with RUNCIL_TOOLCHAIN set. Without a
# case all of them run. To replay one: compare-effects.sh PATH/runcil web
#
# Random playbooks show what no case thinks of. A seed gives the same playbook
# each time, so a case that differs can be written and run again:
#
#   cargo xtask playbooks 17 1 DIR
#   EFFECTS_CASES=DIR sh tests/compare-effects.sh PATH/runcil 17
#
# Remove the tasks that the difference does not need, and put the directory into
# tests/effects/ with a name that says what it shows.
#
# EFFECTS_CASES is the directory of the cases. DOCKER is the docker command, and XTASK the command `cargo xtask`. With
# EFFECTS_REPORT, the states and the logs of a case that fails go there. They
# hold paths and hashes and no contents.
set -eu
runcil=$1
shift
docker=${DOCKER:-docker}
tests=$(cd "$(dirname "$0")" && pwd)
machine=$tests/effects/machine
cases=$(cd "${EFFECTS_CASES:-$tests/effects}" && pwd)
work=$(mktemp -d)
image=runcil-effects:$$
clear() {
    for side in ansible runcil direct; do
        $docker rm -f "runcil-effects-$$-$side" >/dev/null 2>&1 || true
    done
}
cleanup() {
    clear
    $docker image rm "$image" >/dev/null 2>&1 || true
    rm -rf "$work"
}
trap cleanup EXIT

fail() {
    echo "$name: $1" >&2
    exit 1
}

xtask() {
    if [ -n "${XTASK:-}" ]; then
        $XTASK "$@"
    else
        (cd "$tests/.." && cargo run --quiet --locked -p xtask -- "$@")
    fi
}

$docker build --quiet --tag "$image" "$machine" >/dev/null
target=$($docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")

# start SIDE: a machine with the files of the case, before its first run
start() {
    container=runcil-effects-$$-$1
    $docker create --name "$container" --hostname machine --network none --init \
        --memory 1g --memory-swap 1g --cpus 1 --pids-limit 256 \
        "$image" sleep infinity >/dev/null
    $docker cp "$case/." "$container:/effects/case" >/dev/null
    if [ "$1" != ansible ]; then
        $docker cp "$work/$name.$1" "$container:/effects/program" >/dev/null
    fi
    $docker start "$container" >/dev/null
    if [ -f "$case/commands" ]; then
        while read -r command; do
            $docker exec "$container" ln -s /effects/call.sh "/usr/local/bin/$command" </dev/null
        done <"$case/commands"
    fi
    if [ -f "$case/setup.sh" ]; then
        $docker exec "$container" sh -eu /effects/case/setup.sh </dev/null
    fi
    if [ -d "$case/www" ]; then
        $docker exec --detach --env PYTHONDONTWRITEBYTECODE=1 "$container" \
            python3 /effects/serve.py
        $docker exec "$container" timeout 20 bash -c \
            'until : </dev/tcp/127.0.0.1/8080; do sleep 0.1; done' 2>/dev/null
    fi
    $docker exec "$container" /effects/snapshot.sh 0
}

# perform SIDE: both runs, and the files that they leave
perform() {
    container=runcil-effects-$$-$1
    case $1 in ansible) tool=ansible ;; *) tool=program ;; esac
    for run in 1 2; do
        $docker exec "$container" /effects/run.sh "$tool" "$run"
        $docker exec "$container" /effects/snapshot.sh "$run"
    done
    $docker cp "$container:/effects/state" "$out/$1" >/dev/null
    $docker rm -f "$container" >/dev/null
    for run in 1 2; do
        # A conversion, a build or a time limit that fails is no failure of a
        # playbook, so it is no outcome.
        xtask outcome "$tool" "$(cat "$out/$1/$run.status")" "$out/$1/$run.log" \
            >"$out/$1/$run.outcome" || {
            tail -n 40 "$out/$1/$run.log" >&2
            exit 1
        }
    done
}

one() {
    clear
    out=$work/out/$name
    mkdir -p "$out"
    (cd "$case" && "$runcil" convert playbook.yml -o "$work/$name.scenario") 2>"$out/report" || {
        cat "$out/report" >&2
        fail "the playbook does not convert as a whole"
    }
    if [ -f "$case/report" ]; then
        while read -r line; do
            grep -Fq "$line" "$out/report" || {
                cat "$out/report" >&2
                fail "the report does not say: $line"
            }
        done <"$case/report"
    fi
    "$runcil" check --os linux "$work/$name.scenario/playbook.rcl"
    "$runcil" build --target "$target" -o "$work/$name.runcil" \
        "$work/$name.scenario/playbook.rcl" 2>"$out/build" || {
        cat "$out/build" >&2
        fail "the scenario does not build"
    }
    sides='runcil direct'
    if [ -f "$case/no-direct" ]; then
        sides=runcil
        echo "$name: not run as it is: $(cat "$case/no-direct")"
    else
        (cd "$case" && "$runcil" build --target "$target" -o "$work/$name.direct" playbook.yml) \
            2>"$out/direct-build" || {
            cat "$out/direct-build" >&2
            fail "the playbook does not build as it is"
        }
    fi
    for side in ansible $sides; do start "$side"; done
    # The machines have nothing in common, so they work at the same time.
    jobs=
    for side in ansible $sides; do
        perform "$side" &
        jobs="$jobs $!"
    done
    broken=
    for job in $jobs; do wait "$job" || broken=1; done
    if [ -n "$broken" ]; then fail "a machine gives no result"; fi
    # shellcheck disable=SC2086
    xtask effects "$case" "$out" $sides
    echo "$name: the same effects as Ansible, but for the known differences"
}

if [ $# -eq 0 ]; then
    cd "$cases"
    for dir in */; do
        if [ -f "$dir/playbook.yml" ]; then set -- "$@" "${dir%/}"; fi
    done
    [ $# -gt 0 ] || { echo "compare-effects.sh: no case in $cases" >&2; exit 2; }
fi
failed=
for name; do
    case=$cases/$name
    [ -f "$case/playbook.yml" ] || { echo "compare-effects.sh: no case $name" >&2; exit 2; }
    # An error ends the case, and set -e has no effect in a condition.
    set +e
    (
        set -e
        one
    )
    status=$?
    set -e
    if [ "$status" -eq 0 ]; then continue; fi
    failed="$failed $name"
    if [ -n "${EFFECTS_REPORT:-}" ]; then
        mkdir -p "$EFFECTS_REPORT"
        cp -R "$work/out/$name" "$EFFECTS_REPORT/"
        cp -R "$work/$name.scenario" "$EFFECTS_REPORT/$name/scenario" 2>/dev/null || true
        cp -R "$case" "$EFFECTS_REPORT/$name/case"
        {
            "$runcil" --version
            $docker image inspect --format '{{.Id}}' "$image"
            sed -n 's/^FROM //p; s/.*\(ansible-core==[0-9.]*\).*/\1/p' "$machine/Dockerfile"
        } >"$EFFECTS_REPORT/$name/versions"
    fi
done
if [ -n "$failed" ]; then
    echo "compare-effects.sh: other effects than Ansible:$failed" >&2
    exit 1
fi
echo "compare-effects.sh: $# cases"
