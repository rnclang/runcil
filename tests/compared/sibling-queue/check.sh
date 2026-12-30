#!/bin/sh
# A queued restart belongs to changed tasks, not to the whole role.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$(dirname "$0")"
"$runcil" convert playbook.yml -o "$work/export"
exercise() {
    kind=$1
    OUT="$work/$kind"
    export OUT
    mkdir "$OUT"
    apply() {
        choice=$1
        shift
        if [ "$kind" = ansible ]; then
            ansible-playbook -i localhost, playbook.yml -e "choice=$choice" -e "out=$OUT" "$@"
        else
            "$runcil" run "$entry" --choice "$choice" --out "$OUT" "$@"
        fi
    }
    preview=--dry-run
    if [ "$kind" = ansible ]; then preview=--check; fi
    apply both "$preview" >"$work/preview" 2>&1 || { cat "$work/preview"; exit 1; }
    test -z "$(ls -A "$OUT")"
    if apply stop >"$work/failed" 2>&1; then
        echo "Expected the final task to fail ($kind)" >&2
        exit 1
    fi
    grep -q 'Stop before the restart' "$work/failed" || { cat "$work/failed"; exit 1; }
    test -f "$OUT/marker" && test ! -e "$OUT/events" || exit 1
    test "$(cat "$OUT/primary")" = primary
    test "$(cat "$OUT/secondary")" = secondary

    # An unrelated task changes. The failed run left no pending event.
    echo drift >"$OUT/independent"
    apply both
    test "$(cat "$OUT/independent")" = separate
    test ! -e "$OUT/events"

    # Both notifications must coalesce after the final task, including on repair.
    for file in primary secondary marker; do echo drift >"$OUT/$file"; done
    apply both
    test "$(cat "$OUT/events")" = ready
    apply both
    test "$(cat "$OUT/events")" = ready
    echo "$kind verified preview, failure, unrelated drift, repair and repeat"
}
exercise ansible
entry=playbook.yml
exercise direct
entry="$work/export/playbook.rcl"
exercise converted
diff -r "$work/ansible" "$work/direct"
diff -r "$work/ansible" "$work/converted"
