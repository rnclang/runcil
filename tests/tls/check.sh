#!/bin/sh
# A private directory for one compiled program. Only compare public
# identities and file metadata in the report.
set -eu
umask 077
bin=$1
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
export LC_ALL=C RUNCIL_HISTORY=off
key="$work/server key.pem"
request="$work/request.pem"
cert="$work/server.pem"
events="$work/events"

invoke() {
    want=$1
    shift
    cat >inputs.yml <<EOF
key_path: "$key"
request_path: "$request"
cert_path: "$cert"
event_path: "$events"
account: "$(id -un)"
team: "$(id -gn)"
enabled: $enabled
hostname: "$host"
EOF
    status=0
    "$bin" --args-file inputs.yml "$@" >log 2>&1 || status=$?
    if grep -Fq 'PRIVATE KEY' log; then exit 1; fi
    if [ "$want" = ok ]; then
        test "$status" = 0
    else
        test "$status" != 0
        grep -Fq "$want" log
    fi
}

snapshot() {
    stat -c '%i %u:%g %a %s %y' "$key" "$request" "$cert" "$events"
    sha256sum "$key" "$request" "$cert" "$events"
}

check_files() {
    test "$(wc -l <"$events")" = "$1"
    test "$(stat -c %a "$key")" = 600
    test "$(stat -c %a "$request")" = 640
    test "$(stat -c %a "$cert")" = 644
    for f in "$key" "$request" "$cert"; do
        test "$(stat -c '%u:%g' "$f")" = "$(id -u):$(id -g)"
    done
    test "$(sha256sum "$key")" = "$original"
    pub=$(openssl pkey -in "$key" -pubout)
    test "$pub" = "$(openssl req -in "$request" -noout -pubkey)"
    test "$pub" = "$(openssl x509 -in "$cert" -noout -pubkey)"
    openssl req -verify -noout -in "$request"
    openssl verify -check_ss_sig -verify_hostname "$host" -CAfile "$cert" "$cert"
    openssl x509 -in "$cert" -noout -text | grep -q 'Public-Key: (4096 bit)'
    openssl x509 -in "$cert" -noout -ext subjectAltName | grep -Fq "DNS:$host"
    openssl x509 -in "$cert" -noout -ext subjectKeyIdentifier | grep -Fq 'Subject Key Identifier'
    openssl x509 -in "$cert" -noout -checkend 7775400 >/dev/null
    if openssl x509 -in "$cert" -noout -checkend 7776600 >/dev/null; then exit 1; fi
    test -z "$(find "$work" -name '.runcil-tls-*' -print)"
}

host=worker.example
enabled=false
invoke ok
enabled=true
# The collection cannot check a certificate against a planned request.
invoke RCL5006 --dry-run
for f in "$key" "$request" "$cert" "$events"; do test ! -e "$f"; done

invoke ok
original=$(sha256sum "$key")
check_files 1
before=$(snapshot)
invoke ok --dry-run
invoke ok
grep -q ' 0 changed,' log
test "$before" = "$(snapshot)"

chmod 600 "$request" "$cert"
before=$(snapshot)
invoke ok --dry-run
test "$before" = "$(snapshot)"
invoke ok
check_files 2
host=canary.example
invoke ok
check_files 3
before=$(snapshot)
invoke ok
test "$before" = "$(snapshot)"

host='bad/OU=invalid'
invoke RCL4005
test "$before" = "$(snapshot)"
host=canary.example
saved=$key
for kind in link hardlink incompatible; do
    key=$work/$kind
    case $kind in
        link) ln -s "$saved" "$key" ;;
        hardlink) ln "$saved" "$key" ;;
        incompatible) printf '%s\n' 'unrelated contents' >"$key" ;;
    esac
    before=$(snapshot)
    invoke RCL5006 --dry-run
    invoke RCL5006
    test "$before" = "$(snapshot)"
    rm -- "$key"
done
key=$saved
check_files 3
echo "Verified the key, request, certificate, notifications and rejection paths"
