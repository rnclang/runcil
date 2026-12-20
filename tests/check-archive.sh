#!/usr/bin/env bash
# Run from the repository root with the directory from prepare-archive.sh.
# Only echo, used by the example, is on the program's PATH.
set -euo pipefail

root=$(cd "${1:?pass the prepared directory}" && pwd)
work=$(mktemp -d "$root/check.XXXXXXXX")
cp examples/hello.rcl "$work/"
cd "$work"
mkdir path
ln -s "$(type -P echo)" path/echo
offline() {
    env -i PATH="$work/path" RUNCIL_OFFLINE=1 RUNCIL_CACHE="$work/cache" "$@"
}
runcil="$root/bin/runcil"
offline "$runcil" toolchain list | tee parts
grep -Eq '^kit +[^ ]+ +release ' parts
grep -Eq '^pack +[^ ]+ +release ' parts
offline "$runcil" toolchain verify
offline "$runcil" fmt --check hello.rcl
offline "$runcil" check hello.rcl

# Keep exit status separate from both streams. Only the time of a step
# and the run duration may differ between runs.
capture() {
    local name=$1 code=0
    shift
    offline "$@" > "$name.out" 2> "$name.err" || code=$?
    echo "$code" > "$name.status"
    cat "$name.out" "$name.err"
    sed -E 's/ \(([0-9]+\.[0-9]+|[0-9]+m[0-9]+)s\)$//; s/ in ([0-9]+\.[0-9]+|[0-9]+m[0-9]+)s$/ in TIME/' \
        "$name.err" > "$name.log"
}
compare() {
    for suffix in out log status; do
        diff -u "$1.$suffix" "$2.$suffix"
    done
}

capture first "$runcil" run hello.rcl --name World
test "$(cat first.status)" = 0
test "$(cat first.out)" = '"success"'
grep -qx 'Hello, World' first.log
grep -q 'Echo the greeting' first.log
cached=$(find cache/build -name program)
test -x "$cached"

# If a second run attempts to assemble or link anything it must fail.
# Only change the permissions in this disposable copy of the kit.
tools=("$root"/lib/runcil/*/lib/rustlib/*/bin/{llvm-as,rust-lld})
trap 'chmod a+x "${tools[@]}"' EXIT
chmod a-x "${tools[@]}"
capture second "$runcil" run hello.rcl --name World
chmod a+x "${tools[@]}"
trap - EXIT
compare first second

# Build the object-mode program from scratch for an independent comparison.
offline "$runcil" build --link objects --no-cache -o objects hello.rcl
cmp "$cached" objects
offline "$runcil" build -o merged hello.rcl
capture objects ./objects --name World
capture merged ./merged --name World
compare first objects
compare objects merged
capture skipped ./merged --name=
test "$(cat skipped.status)" = 0
test "$(cat skipped.out)" = '"skipped"'

case "$(uname -s)" in
    Linux) other=linux/arm64; runner=("$(type -P qemu-aarch64)") ;;
    Darwin) other=darwin/amd64; runner=(/usr/bin/arch -x86_64) ;;
    *) echo "Unsupported runner" >&2; exit 1 ;;
esac
offline "$runcil" build --target "$other" -o cross hello.rcl
capture cross "${runner[@]}" ./cross --name World
compare merged cross

printf 'message "Hello"\n' > message.rcl
offline "$runcil" build --target linux/amd64 -o message message.rcl
{
    echo '### Offline programs'
    echo '| Program | Bytes |'
    echo '| --- | ---: |'
    for program in merged objects cross message; do
        printf '| %s | %d |\n' "$program" "$(wc -c < "$program")"
    done
    echo
    echo "The cross build targets $other. The message program targets linux/amd64."
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
test "$(wc -c < message)" -le 1000000
