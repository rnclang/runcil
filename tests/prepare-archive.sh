#!/usr/bin/env bash
# Build the layout of a full archive from local packs and a host kit.
# Run at the repository root. The destination must be a new directory.
set -euo pipefail

dest=${1:?pass a new directory}
packs=${2:?pass a directory of runtime packs}
kit=target/kits/kit-${HOST:?set HOST to the host triple}.tar.zst
mkdir "$dest"
dest=$(cd "$dest" && pwd)
mkdir -p "$dest/bin" "$dest/lib" "$dest/archives"
# A pack of a variant, such as pack-linux-amd64-test, is for the
# conformance harness and never part of a release. A local build can have
# the pack of its own machine only.
shopt -s nullglob
archives=("$packs"/pack-*-{amd64,arm64}{,-gnu}.tar.zst)
shopt -u nullglob
[ "${#archives[@]}" -gt 0 ] || { echo "$packs has no pack" >&2; exit 1; }
cp "$kit" "${archives[@]}" "$dest/archives/"

# Compile the local digests into the binary. Restore the checkout even
# when the build fails. A release must work without RUNCIL_TOOLCHAIN.
cp toolchain.lock "$dest/original.lock"
trap 'mv "$dest/original.lock" toolchain.lock' EXIT
unset RUNCIL_TOOLCHAIN
cargo xtask lock --from "$dest/archives"
RUNCIL_RELEASE=1 cargo build --locked -p runcil
cp target/debug/runcil "$dest/bin/"

# Use the install path that checks the digest and makes each part
# read-only. Move only the verified parts into the release layout.
export RUNCIL_CACHE="$dest/install"
"$dest/bin/runcil" toolchain install "$dest"/archives/*.tar.zst
# Move their parent as a unit. On macOS moving a read-only directory
# between two parents would fail because the directory's .. must change.
rmdir "$RUNCIL_CACHE/toolchain/tmp"
mv "$RUNCIL_CACHE/toolchain" "$dest/lib/runcil"
# The file: URLs compiled into runcil must be unusable in the next step.
mv "$dest/archives" "$dest/used-archives"
