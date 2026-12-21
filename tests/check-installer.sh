#!/usr/bin/env bash
# Test refusal and cleanup before an installer can reach the network.
set -euo pipefail

tmp=$(mktemp -d "${TMPDIR:-/tmp}/installer.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
export GIT_ALLOW_PROTOCOL=file LC_ALL=C
unset RUNCIL_TOOLCHAIN
installer=./install-runcil.sh
bash -n "$installer"

refuse() {
    local reason=$1
    shift
    if bash "$installer" "$@" >"$tmp/log" 2>&1; then
        printf 'Unexpected success with %s\n' "$*" >&2
        exit 1
    fi
    grep -Fq -- "$reason" "$tmp/log" || { cat "$tmp/log" >&2; exit 1; }
}

bash "$installer" --help | grep -F -- '--linux-amd64'
refuse 'unknown option' --unknown
refuse 'needs a directory' --prefix
refuse 'absolute path' --prefix relative

mkdir "$tmp/installed"
printf 'keep\n' >"$tmp/installed/file"
ln -s "$tmp/absent" "$tmp/link"
refuse 'already exists' --prefix "$tmp/installed"
refuse 'already exists' --prefix "$tmp/link/"
refuse 'already exists' --prefix "$tmp/installed/file"
test -L "$tmp/link"
test "$(cat "$tmp/installed/file")" = keep
RUNCIL_TOOLCHAIN=/example refuse 'RUNCIL_TOOLCHAIN' --prefix "$tmp/new"
test ! -e "$tmp/new"

# Git refuses the remote protocol after the temporary directory exists.
refuse "not allowed" --linux-amd64 --prefix "$tmp/new"
test ! -e "$tmp/new"
if compgen -G "$tmp/.runcil-build.*" >/dev/null; then
    echo "The installer left a work directory after a failed download" >&2
    exit 1
fi
