#!/bin/sh
# Runs each playbook of tests/effects/ twice with Ansible, and twice as the
# program of its scenario, on machines that start alike. After each run it
# compares everything that the machines have, what the run wrote, the calls of
# the test commands, and the step that failed.
#
# A machine is a container, without a network and with a few packages in a
# repository of its own. A side of a case has one:
#   ansible  ansible-playbook runs playbook.yml
#   runcil   the program of the converted scenario
#   direct   the program that runcil builds from playbook.yml as it is
#
# A case is a directory of tests/effects/:
#   playbook.yml  the playbook, for the hosts all. Every task has a name
#   expect        what Ansible does, so that a case shows its subject
#   systems       the systems of the machines: debian, alpine, rocky, and systemd,
#                 which is Debian with systemd. Without the file it is debian
#   known         differences that are known, each with a reason and an issue,
#                 or docs/convert.md if it is described there. One that does
#                 not occur any more is an error. known.SYSTEM holds for one
#                 system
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
# EFFECTS_CASES is the directory of the cases. DOCKER is the docker command,
# and XTASK the command `cargo xtask`. With EFFECTS_REPORT, the states and the
# logs of a case that fails go there. They hold paths and hashes and no contents.
set -eu
runcil=$1
shift
docker=${DOCKER:-docker}
tests=$(cd "$(dirname "$0")" && pwd)
machine=$tests/effects/machine
cases=$(cd "${EFFECTS_CASES:-$tests/effects}" && pwd)
work=$(mktemp -d)
image=runcil-effects-$$
clear() {
    for side in ansible runcil direct; do
        $docker rm -f "runcil-effects-$$-$side" >/dev/null 2>&1 || true
    done
}
cleanup() {
    clear
    for file in "$work"/image-*; do
        if [ -f "$file" ]; then $docker image rm "$image:${file##*-}" >/dev/null 2>&1 || true; fi
    done
    rm -rf "$work"
}
trap cleanup EXIT

fail() {
    echo "$name on $system: $1" >&2
    exit 1
}

xtask() {
    if [ -n "${XTASK:-}" ]; then
        $XTASK "$@"
    else
        (cd "$tests/.." && cargo run --quiet --locked -p xtask -- "$@")
    fi
}

# build: the image of the system, which a run makes once
build() {
    if [ ! -f "$work/image-$system" ]; then
        $docker build --quiet --tag "$image:$system" --file "$machine/$system.Dockerfile" \
            "$machine" >/dev/null
        : >"$work/image-$system"
    fi
    target=$($docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image:$system")
}

# start SIDE: a machine with the files of the case, before its first run
start() {
    container=runcil-effects-$$-$1
    # The first process: one that waits, or systemd, which needs the rights to
    # mount file systems and to make control groups.
    options=--init
    first='sleep infinity'
    if [ "$system" = systemd ]; then
        options='--privileged --cgroupns private --tmpfs /run --tmpfs /tmp'
        first=/usr/lib/systemd/systemd
    fi
    # shellcheck disable=SC2086
    $docker create --name "$container" --hostname machine --network none \
        --memory 1g --memory-swap 1g --cpus 1 --pids-limit 256 \
        $options "$image:$system" $first >/dev/null
    $docker cp "$case/." "$container:/effects/case" >/dev/null
    if [ "$1" != ansible ]; then
        $docker cp "$work/$name.$1" "$container:/effects/program" >/dev/null
    fi
    $docker start "$container" >/dev/null
    if [ "$system" = systemd ]; then
        # A unit that does not start in a container makes it "degraded".
        $docker exec "$container" timeout 60 sh -c \
            'until [ -S /run/systemd/private ]; do sleep 0.1; done
            systemctl is-system-running --wait >/dev/null || true'
    fi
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
    build
    mkdir -p "$out"
    rm -rf "$work/$name.scenario"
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
    cat "$case/known" "$case/known.$system" >"$out/known" 2>/dev/null || true
    # shellcheck disable=SC2086
    xtask effects "$case" "$out" $sides
    echo "$name on $system: the same effects as Ansible, but for the known differences"
}

if [ $# -eq 0 ]; then
    cd "$cases"
    for dir in */; do
        if [ -f "$dir/playbook.yml" ]; then set -- "$@" "${dir%/}"; fi
    done
    [ $# -gt 0 ] || { echo "compare-effects.sh: no case in $cases" >&2; exit 2; }
fi
for name; do
    if [ ! -f "$cases/$name/playbook.yml" ]; then
        echo "compare-effects.sh: no case $name" >&2
        exit 2
    fi
    { cat "$cases/$name/systems" 2>/dev/null || echo debian; } | sed "s/^/$name /"
done >"$work/list"
failed=
while read -r name system; do
    case=$cases/$name
    out=$work/out/$name-$system
    # An error ends the case, and set -e has no effect in a condition.
    set +e
    (
        set -e
        one
    ) </dev/null
    status=$?
    set -e
    if [ "$status" -eq 0 ]; then continue; fi
    failed="$failed $name-$system"
    if [ -n "${EFFECTS_REPORT:-}" ]; then
        mkdir -p "$EFFECTS_REPORT"
        cp -R "$out" "$EFFECTS_REPORT/"
        cp -R "$work/$name.scenario" "$EFFECTS_REPORT/$name-$system/scenario" 2>/dev/null || true
        cp -R "$case" "$EFFECTS_REPORT/$name-$system/case"
        {
            "$runcil" --version
            $docker image inspect --format '{{.Id}}' "$image:$system" || true
            sed -n 's/^FROM //p; s/.*\(ansible-core==[0-9.]*\).*/\1/p' "$machine/$system.Dockerfile"
        } >"$EFFECTS_REPORT/$name-$system/versions"
    fi
done <"$work/list"
if [ -n "$failed" ]; then
    echo "compare-effects.sh: other effects than Ansible:$failed" >&2
    exit 1
fi
echo "compare-effects.sh: $(wc -l <"$work/list") comparisons"
