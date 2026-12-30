#!/bin/sh
# Check the command boundary in a disposable directory on either CI host.
# The effects suite also checks a real Unix socket with GNU stat on Debian.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sed -e "s@/srv/endpoint.sock@$work/end point@" \
    -e '/^    maintenance: false/d' tests/effects/socket/playbook.yml >"$work/socket.yml"
cd "$work"
export ENDPOINT="$work/end point"
mkdir bin
cat >bin/stat <<'SH'
#!/bin/sh
set -eu
echo called >>calls
[ "$#" = 4 ] && [ "$1" = -c ] && [ "$2" = '%f:%u:%g:%04a' ] &&
    [ "$3" = -- ] && [ "$4" = "$ENDPOINT" ] || exit 99
printf '%s\n' "$RESPONSE"
SH
chmod 700 bin/stat
"$runcil" convert socket.yml -o generated

expect() {
    want=$1
    count=$2
    shift 2
    : >calls
    status=0
    PATH="$work/bin" ./program "$@" >log 2>&1 || status=$?
    if [ "$want" = ok ]; then
        [ "$status" = 0 ] || { cat log >&2; exit 1; }
    elif [ "$status" = 0 ] || ! grep -Fq "$want" log; then
        cat log >&2
        exit 1
    fi
    [ "$(wc -l <calls | tr -d ' ')" = "$count" ] || { cat calls log >&2; exit 1; }
}

for entry in socket.yml generated/socket.rcl; do
    "$runcil" build -o program "$entry"
    export RESPONSE=c1b0:0:0:0660
    expect endpoint.stat.issock 0 --maintenance=false
    : >'end point'
    expect ok 0 --maintenance
    expect ok 1 --maintenance=false --dry-run
    expect ok 1 --maintenance=false
    for kind in 81b0 11b0 a1ff; do
        RESPONSE="$kind:0:0:0660" expect endpoint.stat.issock 1 --maintenance=false
    done
    RESPONSE=c1b0:7:0:0660 expect endpoint.stat.uid 1 --maintenance=false
    RESPONSE=c1b0:0:8:0660 expect endpoint.stat.gid 1 --maintenance=false
    RESPONSE=c180:0:0:0600 expect endpoint.stat.mode 1 --maintenance=false
    for bad in "" c1b0:0:0 c1b0:x:0:0660 c1b0:0:0:0780 c1b0:0:0:0660:0; do
        RESPONSE="$bad" expect "Expected Linux file type" 1 --maintenance=false
    done
    rm 'end point'
    echo "$entry checked the guard, types, ownership, permissions and malformed output"
done
