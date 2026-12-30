#!/bin/sh
# A role with a handler supplied by a sibling needs the calling play.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$(dirname "$0")"
"$runcil" convert playbook.yml -o "$work/play"
"$runcil" convert playbook.yml roles/extra -o "$work/paired"
"$runcil" convert roles/extra playbook.yml -o "$work/reversed"
diff -r "$work/play" "$work/paired"
diff -r "$work/play" "$work/reversed"

OUT=$work/state
export OUT
mkdir "$OUT"
invoke() {
    "$runcil" run "$work/paired/playbook.rcl" --out "$OUT" --choice both "$@"
}
invoke --dry-run
test -z "$(find "$OUT" -mindepth 1 -print -quit)"
invoke
printf 'restart\nrestart\nrefresh\n' >"$work/expected"
diff "$work/expected" "$OUT/events"
invoke >"$work/again" 2>&1 || { cat "$work/again"; exit 1; }
grep -q ', 0 changed,' "$work/again"
diff "$work/expected" "$OUT/events"
