#!/bin/sh
# Downloads the public Ansible roles of tests/public-roles/roles.txt, converts
# each of them, compares the report with the expected one, and checks the
# modules. The roles are read as data: nothing here runs a part of them.
#
# usage: run-public-roles.sh runcil
#
# UPDATE=1 writes the reports instead of comparing them.
set -eu
runcil=$1
dir=$(cd "$(dirname "$0")/public-roles" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
    echo "run-public-roles.sh: $1" >&2
    exit 1
}

mkdir "$work/roles" "$work/out"
cd "$work/roles"
count=0
while read -r name repository commit; do
    case $name in '' | '#'*) continue ;; esac
    mkdir "$name"
    curl -fsSL --retry 5 --retry-all-errors --max-time 120 \
        -o "$work/$name.tar.gz" "https://codeload.github.com/$repository/tar.gz/$commit"
    tar -xzf "$work/$name.tar.gz" --strip-components 1 -C "$name"
    status=0
    "$runcil" convert "$name" -o "$work/out/$name" 2>"$work/$name.txt" || status=$?
    # 1 says that the report names something that was not converted.
    [ "$status" -le 1 ] || {
        cat "$work/$name.txt" >&2
        fail "$name: convert ends with the status $status"
    }
    if [ -n "${UPDATE:-}" ]; then
        cp "$work/$name.txt" "$dir/$name.txt"
    else
        diff "$dir/$name.txt" "$work/$name.txt" || fail "$name: another report than expected"
    fi
    find "$work/out/$name" -name '*.rcl' -exec \
        "$runcil" check --os linux --project-root "$work/out/$name" {} + ||
        fail "$name: the modules do not pass the check"
    echo "$name: converted, $(grep -c ': not converted: ' "$work/$name.txt" || true) places are left"
    count=$((count + 1))
done <"$dir/roles.txt"
[ "$count" -ge 3 ] || fail "three roles are expected, found $count"
