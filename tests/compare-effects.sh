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
#                 which is Debian with systemd. Without the file it is debian.
#                 With ssh, both sides work on such a machine from another
#                 one: Ansible from a container, and `runcil run` from here
#   known         differences that are known, each with a reason and an issue,
#                 or docs/convert.md if it is described there. One that does
#                 not occur any more is an error. known.SYSTEM holds for one
#                 system
#   report        lines that the report of convert has to have
#   commands      names of commands that only note how they are called. A
#                 program bin/NAME of the case runs after the note
#   setup.sh      prepares each machine before the first run
#   preview.sh    optional local preview assertions for each side before application
#   after.sh      optional assertions after each snapshot, given the side and run
#   times         paths whose modification time counts
#   www           files that a server on 127.0.0.1:8080 of the machine has. A
#                 request is a call, such as `GET /tool 200`
#   no-direct     why the playbook does not run as it is
#   verify.rcl    optional native scenario for checks beyond the comparison
#   verify.sh     exercises /effects/verify in the converted program's machine
#                 after both snapshots have been compared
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
# EFFECTS_CASES is the directory of the cases. EFFECTS_SYSTEMS names the systems
# to use, with spaces between them; without it all are. DOCKER is the docker
# command, and XTASK the command `cargo xtask`. With EFFECTS_REPORT, the states
# and the logs of a case that fails go there. They hold paths and hashes and no
# contents. A repeated failure gets a new directory with a suffix.
set -eu
runcil=$1
shift
docker=${DOCKER:-docker}
tests=$(cd "$(dirname "$0")" && pwd)
machine=$tests/effects/machine
cases=$(cd "${EFFECTS_CASES:-$tests/effects}" && pwd)
work=$(mktemp -d)
image=runcil-effects-$$
network=runcil-effects-$$
clear() {
    for side in ansible runcil direct; do
        $docker rm -f "runcil-effects-$$-$side" >/dev/null 2>&1 || true
    done
    $docker rm -f "runcil-effects-$$-control" >/dev/null 2>&1 || true
    $docker network rm "$network" >/dev/null 2>&1 || true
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
        # The servers of several projects have to answer, and one can fail.
        tries=1
        until BUILDKIT_PROGRESS=plain $docker build --tag "$image:$system" \
            --file "$machine/$system.Dockerfile" "$machine" >"$work/build.log" 2>&1; do
            echo "$name on $system: image build attempt $tries failed" >&2
            tail -n 40 "$work/build.log" | cut -c 1-512 | sed 's/^/    /' >&2
            [ "$tries" -lt 3 ] || fail "the image does not build"
            tries=$((tries + 1))
            sleep 20
        done
        : >"$work/image-$system"
    fi
    target=$($docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image:$system")
}

# connect: what the sides need to work over SSH: a network without a way out, a
# key, and the machine from which Ansible works
connect() {
    $docker network create --internal --subnet 10.187.65.0/24 "$network" >/dev/null
    [ -f "$work/key" ] || ssh-keygen -q -t ed25519 -N '' -C runcil-effects -f "$work/key"
    $docker create --name "runcil-effects-$$-control" --network "$network" --init \
        "$image:$system" sleep infinity >/dev/null
    $docker cp "$case/." "runcil-effects-$$-control:/effects/case" >/dev/null
    $docker cp "$work/key" "runcil-effects-$$-control:/effects/key" >/dev/null
    $docker start "runcil-effects-$$-control" >/dev/null
    $docker exec "runcil-effects-$$-control" chown 0:0 /effects/key
}

# address SIDE: the address of its machine
address() {
    case $1 in
    ansible) echo 10.187.65.11 ;;
    runcil) echo 10.187.65.12 ;;
    direct) echo 10.187.65.13 ;;
    esac
}

# over SIDE RUN: a run over SSH. The machine has the calls, and the output and
# the status come from the machine that works on it.
over() {
    $docker exec "$container" sh -c ': >/effects/calls'
    if [ "$1" = ansible ]; then
        $docker exec "runcil-effects-$$-control" /effects/run.sh ansible "$2" "$(address "$1")"
        for part in log status; do
            $docker cp "runcil-effects-$$-control:/effects/state/$2.$part" "$work/$1.$2.$part" \
                >/dev/null
        done
    else
        case $1 in runcil) source=$out/scenario/playbook.rcl ;; *) source=$case/playbook.yml ;; esac
        printf 'hosts:\n  machine: {address: %s, user: root}\n' "$(address "$1")" >"$work/hosts-$1.yaml"
        mkdir -p "$work/$1.home"
        status=0
        HOME=$work/$1.home RUNCIL_CACHE=$work/cache SSH_AUTH_SOCK='' timeout -k 5 300 \
            "$runcil" run --inventory "$work/hosts-$1.yaml" --verify new --identity-file "$work/key" \
            --events json --no-history "$source" >"$work/$1.$2.log" 2>&1 </dev/null || status=$?
        echo "$status" >"$work/$1.$2.status"
    fi
    $docker exec "$container" cp /effects/calls "/effects/state/$2.calls"
}

# start SIDE: a machine with the files of the case, before its first run
start() {
    container=runcil-effects-$$-$1
    # The first process: one that waits, or systemd, which needs the rights to
    # mount file systems and to make control groups.
    options=--init
    first='sleep infinity'
    case $system in systemd | ssh)
        options='--privileged --cgroupns private --tmpfs /run --tmpfs /tmp'
        first=/usr/lib/systemd/systemd
        ;;
    esac
    # A machine that restarts keeps its address.
    case $system in
    ssh) options="$options --network $network --ip $(address "$1") --restart always" ;;
    *) options="$options --network none" ;;
    esac
    # shellcheck disable=SC2086
    $docker create --name "$container" --hostname machine \
        --memory 1g --memory-swap 1g --cpus 1 --pids-limit 256 \
        $options "$image:$system" $first >/dev/null
    $docker cp "$case/." "$container:/effects/case" >/dev/null
    if [ "$system" != ssh ] && [ "$1" != ansible ]; then
        $docker cp "$work/$name.$1" "$container:/effects/program" >/dev/null
    fi
    $docker start "$container" >/dev/null
    if [ "$first" != 'sleep infinity' ]; then
        # A unit that does not start in a container makes it "degraded".
        $docker exec "$container" timeout 60 sh -c \
            'until [ -S /run/systemd/private ]; do sleep 0.1; done
            systemctl is-system-running --wait >/dev/null || true'
    fi
    if [ "$system" = ssh ]; then
        $docker exec --interactive "$container" sh -c \
            'umask 077; mkdir -p /root/.ssh; cat >/root/.ssh/authorized_keys' <"$work/key.pub"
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
    if [ -f "$case/preview.sh" ]; then
        $docker exec "$container" timeout -k 5 300 sh -eu /effects/case/preview.sh "$1" </dev/null
    fi
}

# perform SIDE: both runs, and the files that they leave
perform() {
    container=runcil-effects-$$-$1
    case $1 in ansible) tool=ansible ;; *) tool=program ;; esac
    for run in 1 2; do
        if [ "$system" = ssh ]; then
            over "$1" "$run"
        else
            $docker exec "$container" /effects/run.sh "$tool" "$run"
        fi
        $docker exec "$container" /effects/snapshot.sh "$run"
        if [ -f "$case/after.sh" ]; then
            $docker exec "$container" timeout -k 5 60 sh -eu /effects/case/after.sh "$1" "$run" </dev/null
        fi
    done
    $docker cp "$container:/effects/state" "$out/$1" >/dev/null
    if [ "$system" = ssh ]; then
        for run in 1 2; do
            for part in log status; do mv "$work/$1.$run.$part" "$out/$1/$run.$part"; done
        done
    fi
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
    mkdir "$out"
    build
    (cd "$case" && "$runcil" convert playbook.yml -o "$out/scenario") 2>"$out/report" || {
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
    "$runcil" check --os linux "$out/scenario/playbook.rcl"
    "$runcil" build --target "$target" -o "$work/$name.runcil" \
        "$out/scenario/playbook.rcl" 2>"$out/build" || {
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
    if [ "$system" = ssh ]; then connect; fi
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
    if [ -f "$case/verify.rcl" ]; then
        "$runcil" build --target "$target" -o "$work/$name.verify" "$case/verify.rcl"
        container=runcil-effects-$$-runcil
        $docker cp "$work/$name.verify" "$container:/effects/verify"
        $docker exec "$container" sh -eu /effects/case/verify.sh
    fi
    # The optional verification runs on the machine that produced the
    # snapshots. Keep it alive until both the comparison and that check pass.
    for side in ansible $sides; do
        $docker rm -f "runcil-effects-$$-$side" >/dev/null
    done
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
    { cat "$cases/$name/systems" 2>/dev/null || echo debian; } | while read -r system; do
        case " ${EFFECTS_SYSTEMS:-$system} " in *" $system "*) echo "$name $system" ;; esac
    done
done >"$work/list"
[ -s "$work/list" ] || { echo "compare-effects.sh: no case for $EFFECTS_SYSTEMS" >&2; exit 2; }
failed=
unbuilt=
while read -r name system; do
    case=$cases/$name
    # Keep each conversion with its own results, including when a later
    # system fails to build and never reaches conversion.
    out=$(mktemp -d "$work/result.XXXXXXXX")/$name-$system
    # An error ends the case, and set -e has no effect in a condition.
    set +e
    (
        set -e
        one
    ) </dev/null
    status=$?
    set -e
    if [ "$status" -eq 0 ]; then continue; fi
    if [ -f "$work/image-$system" ]; then
        failed="$failed $name-$system"
    else
        unbuilt="$unbuilt $name-$system"
    fi
    if [ -n "${EFFECTS_REPORT:-}" ]; then
        mkdir -p "$EFFECTS_REPORT"
        report=$EFFECTS_REPORT/$name-$system
        if [ -e "$report" ] || [ -L "$report" ]; then
            report=$(mktemp -d "$report.XXXXXXXX")
            echo "compare-effects.sh: saving another failure in $report" >&2
        else
            mkdir "$report"
        fi
        cp -R "$out/." "$report/"
        cp -R "$case" "$report/case"
        {
            "$runcil" --version
            $docker image inspect --format '{{.Id}}' "$image:$system" || true
            sed -n 's/^FROM //p; s/.*\(ansible-core==[0-9.]*\).*/\1/p' "$machine/$system.Dockerfile"
        } >"$report/versions"
    fi
done <"$work/list"
if [ -n "$unbuilt" ]; then echo "compare-effects.sh: no image for:$unbuilt" >&2; fi
if [ -n "$failed" ]; then echo "compare-effects.sh: failed comparisons:$failed" >&2; fi
if [ -n "$unbuilt$failed" ]; then exit 1; fi
echo "compare-effects.sh: $(wc -l <"$work/list") comparisons"
