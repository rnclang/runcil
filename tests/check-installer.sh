#!/usr/bin/env bash
# Test refusals, the choice of the revision and the cleanup, without the
# network.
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
refuse 'needs a tag' --rev
refuse 'needs a tag' --rev ''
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
refuse "not allowed" --rev master --prefix "$tmp/new"
test ! -e "$tmp/new"
if compgen -G "$tmp/.runcil-build.*" >/dev/null; then
    echo "The installer left a work directory after a failed download" >&2
    exit 1
fi

# Which revision the installer takes. Git reads the addresses on GitHub from
# a local repository, whose Cargo.toml pins no runtime, so every run stops
# after the checkout.
remote="$tmp/remote/runcil.git"
git init --quiet --initial-branch=master "$remote"
commit() {
    git -C "$remote" -c user.name=test -c user.email=test@example.com \
        commit --quiet --allow-empty --message "$1"
}
export GIT_CONFIG_COUNT=1
export GIT_CONFIG_KEY_0="url.file://$tmp/remote/.insteadOf"
export GIT_CONFIG_VALUE_0=https://github.com/rnclang/
commit first
touch "$remote/Cargo.toml"
git -C "$remote" add Cargo.toml
commit second
git -C "$remote" config uploadpack.allowAnySHA1InWant true
takes() {
    local name=$1 ref=$2
    shift 2
    refuse 'Cannot find the runtime revision' "$@" --prefix "$tmp/new"
    grep -Fqx "Building Runcil $name ($(git -C "$remote" rev-parse "$ref^{commit}"))." "$tmp/log" ||
        { cat "$tmp/log" >&2; exit 1; }
}

git -C "$remote" tag kit-1.100.1
git -C "$remote" tag v1.0.0-rc.1
takes master master
for tag in v0.9.0 v0.10.0 v0.2.11; do
    commit "$tag"
    git -C "$remote" -c user.name=test -c user.email=test@example.com \
        tag --annotate --message "$tag" "$tag"
done
commit later
takes v0.10.0 v0.10.0
takes v0.2.11 v0.2.11 --rev v0.2.11
takes master master --rev master
first=$(git -C "$remote" rev-parse 'v0.9.0^{commit}')
takes "$first" "$first" --rev "$first"
refuse 'Cannot fetch the revision absent of runcil' --rev absent --prefix "$tmp/new"
test ! -e "$tmp/new"

# The archive script takes the packs that are there. The installer builds the
# pack of one machine. A stand-in for cargo stops the script after the copies.
prepare=$PWD/tests/prepare-archive.sh
mkdir -p "$tmp/bin" "$tmp/root/target/kits"
printf '#!/bin/sh\nexit 7\n' >"$tmp/bin/cargo"
chmod +x "$tmp/bin/cargo"
cd "$tmp/root"
touch toolchain.lock target/kits/kit-test.tar.zst
layout() {
    local name=$1 want=$2 pack
    shift 2
    mkdir "packs-$name"
    for pack in "$@"; do touch "packs-$name/pack-$pack.tar.zst"; done
    status=0
    HOST=test PATH="$tmp/bin:$PATH" bash "$prepare" "$name" "packs-$name" 2>"$tmp/log" || status=$?
    if [ "$status" != "$want" ]; then
        printf 'The layout %s ended with %s\n' "$name" "$status" >&2
        cat "$tmp/log" >&2
        exit 1
    fi
}
layout one 7 darwin-arm64 darwin-arm64-test
test "$(ls one/archives)" = "$(printf '%s\n' kit-test.tar.zst pack-darwin-arm64.tar.zst)"
layout two 7 linux-amd64 darwin-arm64
test "$(ls two/archives)" = "$(printf '%s\n' kit-test.tar.zst pack-darwin-arm64.tar.zst pack-linux-amd64.tar.zst)"
layout none 1
grep -Fq 'packs-none has no pack' "$tmp/log"
