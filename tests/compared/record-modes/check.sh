#!/bin/sh
# A caller of the exported role may supply a different record directly.
# Stop before the affected step even when its destination already exists.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$(dirname "$0")"
"$runcil" convert playbook.yml -o "$work/export" 2>"$work/notes" || { cat "$work/notes"; exit 1; }
cd "$work"
role=export/roles/install/install.rcl
mkdir -p files/blue/tree/child
chmod 700 files/blue files/blue/tree files/blue/tree/child
printf 'old' >files/blue/mode
chmod 600 files/blue/mode
args() {
    printf 'rights: {file: "%s", directory: "%s"}\nfolder: blue\nout: "%s/files"\n' "$1" "$2" "$work" >args.yml
}
run() {
    "$runcil" run "$role" --args-file "$work/args.yml" "$@" >log 2>&1
}
refuse() {
    if run; then echo "an unexpected $1 mode was accepted" >&2; exit 1; fi
    grep -F "No converted mode for rights.$1" log || { cat log; exit 1; }
    test "$(cat files/blue/mode)" = old
    test ! -f files/blue/info
}
args 0640 0777
refuse directory
test "$(find files/blue -type d ! -perm 0700 -print)" = ""
args 0666 0750
refuse file
test -f files/blue/mode && test -z "$(find files/blue/mode ! -perm 0600 -print)"
args 0640 0750
run || { cat log; exit 1; }
test "$(cat files/blue/mode)" = 0640
test "$(cat files/blue/info)" = 0640
test -z "$(find files/blue -type d ! -perm 0750 -print)"
test -z "$(find files/blue -type f ! -perm 0640 -print)"
run || { cat log; exit 1; }
grep -F ', 0 changed,' log || { cat log; exit 1; }
