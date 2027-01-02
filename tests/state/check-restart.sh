#!/bin/bash
# Called for the disposable unit of run-state.sh after service.rcl stops it.
# Requires systemctl show with UTC microseconds (systemd 251 or a backport).
set -euo pipefail
app=$1
cd "$2"
export LC_ALL=C RUNCIL_HISTORY=off
unit=runcil-state.service
active() { systemctl show -p ActiveEnterTimestamp --timestamp=us+utc --value -- "$unit"; }
pid() { systemctl show -p ExecMainPID --value -- "$unit"; }
run() {
    "$app" --config "$PWD/config" --other "$PWD/other" "$@" >got 2>log
}
expect() {
    if ! run || ! grep -Fxq "$1" got; then cat got log; exit 1; fi
}

# The unit is a oneshot. ExecMainPID identifies its most recent start
# even after the command has exited.
touch -d '2000-01-01 UTC' config other
expect true
first=$(pid)
test "$first" -gt 0
expect false
test "$(pid)" = "$first"

# A write completed, but the process that wrote it never restarted the
# service. Move one microsecond past the activation without a fixed sleep.
micros=$(date -u -d "$(active)" '+%s%6N')
instant() { printf '@%u.%06u' "$(($1 / 1000000))" "$(($1 % 1000000))"; }
touch -d "$(instant "$micros")" config
expect false
touch -d "$(instant "$((micros + 1))")" config
run --dry-run || { cat log; exit 1; }
grep -q '1 operation planned' got
test "$(pid)" = "$first"
mv other saved
if run; then echo "accepted a missing input" >&2; exit 1; fi
grep -q RCL5201 log
test "$(pid)" = "$first"
mv saved other
expect true
second=$(pid)
test "$second" -gt 0
test "$second" != "$first"
expect false
test "$(pid)" = "$second"
systemctl stop -- "$unit"
