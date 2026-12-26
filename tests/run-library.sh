#!/bin/sh
# Builds tests/library/site.rcl as a library for this machine, compiles the
# host tests/library/host.c with the header that the build writes, and runs it
# (spec/library.md, docs/library.md). On Linux it does this for glibc, and in a
# container for musl.
#
# usage: run-library.sh runcil
#
# runcil is the full path of the command, with RUNCIL_TOOLCHAIN set.
set -eu
runcil=${1:?pass the full path of runcil}
here=$(cd "$(dirname "$0")/library" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export RUNCIL_HISTORY="$work/history"
touch "$work/out" "$work/err"
case=build

fail() {
    echo "run-library.sh: $case: $1" >&2
    cat "$work/out" "$work/err" >&2
    exit 1
}

# Runs the command in the work directory, and compares its status.
expect() {
    want=$1
    shift
    got=0
    (cd "$work" && "$@") >"$work/out" 2>"$work/err" </dev/null || got=$?
    [ "$got" = "$want" ] || fail "the status is $got and not $want"
}

says() {
    grep -F -- "$2" "$work/$1" >/dev/null || fail "$1 does not have: $2"
}

case $(uname -s) in
Darwin) file=libsite.dylib path=-Wl,-rpath,@executable_path symbols="nm -gU" ;;
*) file=libsite.so path='-Wl,-rpath,$ORIGIN' symbols="nm -D --defined-only" ;;
esac
cp "$here/site.rcl" "$here/hosts.rcl" "$here/host.c" "$work"

expect 0 "$runcil" build --emit library site.rcl
[ -f "$work/$file" ] && [ -f "$work/site.h" ] || fail "a file is missing"

case="the exported symbols"
expect 0 $symbols "$file"
awk '{ sub("@.*", "", $NF); print $NF }' "$work/out" | grep . >"$work/names"
[ "$(sed 's/^_//' "$work/names")" = site_library ] || fail "there is another symbol"

case="a second build"
mkdir "$work/again"
expect 0 "$runcil" build --emit library -o "again/$file" site.rcl
cmp "$work/$file" "$work/again/$file" || fail "it has other bytes"
expect 0 "$runcil" build --emit library -o "again/$file" site.rcl

case="a file with the name of the header"
echo "int mine;" >"$work/again/site.h"
expect 2 "$runcil" build --emit library -o "again/$file" site.rcl
says err "which runcil did not write"
[ "$(cat "$work/again/site.h")" = "int mine;" ] || fail "the file is gone"

case="command lines"
expect 2 "$runcil" build --emit library -o my-site.so site.rcl
says err "no identifier of C"
expect 2 "$runcil" build --emit library --link objects site.rcl
expect 2 "$runcil" build --libc musl site.rcl
expect 2 "$runcil" build --emit library --libc glibc --target darwin/arm64 site.rcl
says err "--libc is for Linux"

# Runs the program host with its library in the ways of a host.
hosts() {
    kind=$1
    shift
    case="$kind: the description"
    expect 0 "$@" ./host
    says out '"params":[{"name":"name"'

    case="$kind: a run"
    rm -f "$work/greeting"
    expect 0 "$@" ./host '{"name": "Ann"}'
    says out 'result {"status":0,"output":{"name":"Ann","times":1}'
    [ "$(cat "$work/greeting")" = "Hello, Ann" ] || fail "the file is not there"
    if grep -F s3cret "$work/out" "$work/err" >/dev/null; then fail "a secret is visible"; fi
    [ ! -s "$work/err" ] || fail "the library wrote to standard error"
    [ ! -e "$work/history" ] || fail "the library wrote a record"
    [ "$(grep -c '^event ' "$work/out")" = "$(sed -n 's/^events //p' "$work/out")" ] ||
        fail "the events do not add up"

    case="$kind: a dry run"
    rm -f "$work/greeting"
    expect 4 "$@" ./host '{"name": "Ann"}' --dry-run --exit-code
    [ ! -e "$work/greeting" ] || fail "it wrote the file"

    case="$kind: a wrong request"
    expect 2 "$@" ./host '{"nam": "Ann"}'
    says out '"messages":['
    says out 'events 0'

    case="$kind: a canceled run"
    expect 1 "$@" ./host '{"name": "Ann"}' cancel
    says out '"code":"RCL5004","message":"the call was ended: the run was canceled"'
}

case="a host in C"
expect 0 cc -std=c99 -Wall -Wextra -Werror -o host host.c -L. -lsite "$path"
hosts "$(uname -s)"

# The same host with a library that reads an inventory.
case="an inventory"
printf 'hosts:\n  web01: {address: 10.0.0.11}\n  web02: {address: 10.0.0.12}\n' >"$work/inventory.yaml"
expect 0 "$runcil" build --emit library -o "$file" hosts.rcl
expect 0 ./host '{}' --inventory=inventory.yaml --limit=web02
says out 'result {"status":0,"output":["web02"]'
expect 2 ./host '{}' --inventory=-
says out 'a library has no input'
[ "$(uname -s)" = Linux ] || exit 0

case="a host in C with musl"
rm "$work/$file" "$work/host"
expect 0 "$runcil" build --emit library --libc musl site.rcl
name=runcil-library-$$
trap 'docker rm -f "$name" >/dev/null 2>&1; rm -rf "$work"' EXIT
docker run -d --name "$name" -v "$work:/work" -w /work alpine:3.22.0 sleep 600 >/dev/null
expect 0 docker exec "$name" apk add --no-cache gcc musl-dev
expect 0 docker exec "$name" cc -std=c99 -Wall -Wextra -Werror -o host host.c -L. -lsite "$path"
# The files that the container writes belong to this user.
expect 0 docker exec "$name" chmod 777 /work
hosts musl docker exec -u "$(id -u):$(id -g)" "$name"
