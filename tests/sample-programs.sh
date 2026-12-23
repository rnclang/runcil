#!/usr/bin/env bash
# Builds the sample programs of design/runtime.md, section 10, for
# linux/amd64 in both link modes, prints their sizes and the times of their
# links as a table, and fails if a program is above its limit there.
#
# usage: sample-programs.sh runcil [sample...]
#
# runcil is the command, with RUNCIL_TOOLCHAIN set, and a sample the name of a
# file of tests/samples. Without one, all are built. The link is the run of
# lld alone. Its processor time is that of all of its threads.
set -euo pipefail

runcil=$(cd "$(dirname "${1:?pass the path of runcil}")" && pwd)/$(basename "$1")
shift
if [ $# = 0 ]; then
    set -- message installer network sessions full
fi
samples=$(cd "$(dirname "$0")/samples" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# A kit whose lld writes the time of each run into a file.
kit=$("$runcil" toolchain list 2>/dev/null | sed -n 's/^kit .* RUNCIL_TOOLCHAIN *\(\/.*\)$/\1/p' | head -1)
: "${kit:?RUNCIL_TOOLCHAIN has no kit}"
timed="$work/kits/$(basename "$kit")"
mkdir -p "$timed/bin"
for tool in llvm-as lld; do
    real="$kit/$(jq -r --arg tool "$tool" '.programs[$tool]' "$kit/kit.json")"
    if [ "$tool" = lld ]; then
        printf '#!/bin/bash\nTIMEFORMAT="%%R %%U %%S"\n{ time "%s" "$@" 2>&3; } 3>&2 2>"%s"\n' "$real" "$work/time"
    else
        printf '#!/bin/sh\nexec "%s" "$@"\n' "$real"
    fi >"$timed/bin/$tool"
    chmod 755 "$timed/bin/$tool"
done
jq '.programs = {"llvm-as": "bin/llvm-as", "lld": "bin/lld"}' "$kit/kit.json" >"$timed/kit.json"
export RUNCIL_TOOLCHAIN="$work/kits:$RUNCIL_TOOLCHAIN"

# The limits of the design, in bytes.
limit() {
    case "$1" in
    message) echo 1000000 ;;
    installer) echo 1500000 ;;
    network) echo 2700000 ;;
    sessions) echo 3500000 ;;
    full) echo 4600000 ;;
    *) echo "$1 is no sample program" >&2; exit 2 ;;
    esac
}

echo '| Program | Link mode | Bytes | Limit | Elapsed time of the link | Processor time |'
echo '| --- | --- | ---: | ---: | ---: | ---: |'
above=
for sample in "$@"; do
    limit=$(limit "$sample")
    for mode in merged objects; do
        program="$work/$sample-$mode"
        "$runcil" build --no-cache --target linux/amd64 --link "$mode" -o "$program" \
            "$samples/$sample.rcl" 2>"$work/err" || { cat "$work/err" >&2; exit 1; }
        size=$(($(wc -c <"$program")))
        read -r elapsed user system <"$work/time"
        cpu=$(awk -v u="$user" -v s="$system" 'BEGIN { printf "%.2f", u + s }')
        printf '| `%s` | `%s` | %d | %d | %s s | %s s |\n' "$sample" "$mode" "$size" "$limit" "$elapsed" "$cpu"
        if [ "$size" -gt "$limit" ]; then
            above="$above $sample as $mode;"
        fi
    done
done
if [ -n "$above" ]; then
    echo "Above the limit of design/runtime.md, section 10:$above" >&2
    exit 1
fi
