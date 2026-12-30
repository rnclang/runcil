#!/bin/sh
# A read of a file that a dry run has planned must stay behind the guard.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R tests/compared/preview-mode/. "$work/"
cd "$work"
"$runcil" convert playbook.yml -o generated

check_mode() {
    kind=$1
    shift
    out=$work/$kind
    mkdir "$out"
    "$@" --out "$out" --dry-run >preview 2>&1 || { cat preview >&2; exit 1; }
    grep -F preview-only preview
    if grep -F apply-only preview; then exit 1; fi
    test -z "$(ls -A "$out")"
    "$@" --out "$out" >apply 2>&1 || { cat apply >&2; exit 1; }
    grep -F apply-only apply
    if grep -F preview-only apply; then exit 1; fi
    test "$(cat "$out/state")" = ready
    test "$(cat "$out/label")" = approved
    "$@" --out "$out" >again 2>&1
    grep -F ' 0 changed,' again
    printf drift >"$out/state"
    "$@" --dry-run --out "$out" >preview 2>&1
    grep -F preview-only preview
    test "$(cat "$out/state")" = drift
    "$@" --out "$out" >repair 2>&1
    test "$(cat "$out/state")" = ready
}

check_mode direct "$runcil" run playbook.yml
check_mode converted "$runcil" run generated/playbook.rcl
"$runcil" build -o program generated/playbook.rcl
check_mode compiled ./program
printf '%s\n' 'message "preview-flag-set" when run.dryRun' 'output: run.dryRun' >mode.rcl
"$runcil" build -o mode mode.rcl
test "$(./mode)" = false
./mode --dry-run >mode.log 2>&1
grep -F preview-flag-set mode.log
