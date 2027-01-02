#!/bin/sh
# Exercise report isolation, retries and diagnostics without a daemon.
set -eu
tests=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir bin sample
export PATH="$work/bin:$PATH" DOCKER="$work/bin/engine"
export EFFECTS_CASES="$work" EFFECTS_REPORT="$work/report" EFFECTS_SYSTEMS="debian rocky"
printf 'debian\nrocky\n' >sample/systems
: >sample/playbook.yml

# The first system produces a scenario, then fails during conversion. The
# second fails even earlier. There must be no scenario for the second.
cat >bin/cli <<'SH'
#!/bin/sh
set -eu
case $1 in
    --version) echo fixture ;;
    convert) mkdir "$4"; echo first >"$4/playbook.rcl"; exit 1 ;;
    *) exit 2 ;;
esac
SH
cat >bin/sleep <<'SH'
#!/bin/sh
test "$1" = 20 && echo delay >>delays
SH
cat >bin/engine <<'SH'
#!/bin/sh
set -eu
case $1 in
    rm|network) exit 0 ;;
    image) echo linux/amd64 ;;
    build)
        case " $* " in
            *:debian*) echo successful-build-noise >&2; exit 0 ;;
        esac
        echo attempt >>attempts
        case " $* " in *" --quiet "*) exit 1 ;; esac
        echo old-build-noise
        i=0
        while [ "$i" -lt 100 ]; do echo progress; i=$((i + 1)); done
        echo diagnostic-from-stdout
        echo diagnostic-from-stderr >&2
        exit 1 ;;
    *) exit 2 ;;
esac
SH
chmod +x bin/cli bin/sleep bin/engine
status=0
sh "$tests/compare-effects.sh" "$work/bin/cli" sample >log 2>&1 || status=$?
test "$status" = 1
test "$(wc -l <attempts)" -eq 3
test "$(wc -l <delays)" -eq 2
test "$(cat report/sample-debian/scenario/playbook.rcl)" = first
test -f report/sample-rocky/versions
test ! -e report/sample-rocky/scenario
test "$(grep -c diagnostic-from-stdout log)" -eq 3
test "$(grep -c diagnostic-from-stderr log)" -eq 3
if grep -q 'build-noise' log; then exit 1; fi
grep -Fxq 'compare-effects.sh: no image for: sample-rocky' log
grep -Fxq 'compare-effects.sh: failed comparisons: sample-debian' log

# A retry with an existing report must not combine the two runs either.
mkdir report/sample-rocky/scenario
echo earlier >report/sample-rocky/scenario/playbook.rcl
status=0
sh "$tests/compare-effects.sh" "$work/bin/cli" sample >retry 2>&1 || status=$?
test "$status" = 1
test "$(cat report/sample-rocky/scenario/playbook.rcl)" = earlier
set -- report/sample-rocky.*
test "$#" = 1
test -f "$1/versions"
test ! -e "$1/scenario"
set -- report/sample-debian.*
test "$#" = 1
test "$(cat "$1/scenario/playbook.rcl")" = first
