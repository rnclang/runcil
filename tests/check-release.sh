#!/bin/sh
# Check the two forms of a release on a machine without Rust and without a
# network: the directory from the full archive, and the bare binary. The
# caller turns the network off, so that a download fails.
set -eu

full=${1:?pass the directory from the full archive}
bare=${2:?pass the bare binary}

if command -v cargo || command -v rustc; then
    echo "This machine has Rust. Take it out of PATH." >&2
    exit 1
fi
work=$(mktemp -d)
trap 'chmod -R u+w "$work"; rm -rf "$work"' EXIT
cd "$work"
export HOME="$work" RUNCIL_HISTORY=off

cat > hello.rcl <<'RCL'
param name: string = "world"

exec ["echo", name] as greeting

output: greeting.text
RCL

echo "The full archive"
export RUNCIL_CACHE="$work/full-cache"
runcil="$full/bin/runcil"
"$runcil" version
"$runcil" toolchain list > parts
cat parts
test "$(grep -c '^kit .* release ' parts)" = 1
# One for the programs of each target, and two for libraries with glibc.
test "$(grep -c '^pack .* release ' parts)" = 6
# The list also has the kits of the other three systems.
test "$(grep -c '^kit .* missing ' parts)" = 3
test "$(wc -l < parts)" -eq 10
"$runcil" toolchain verify
test -s "$full/LICENSE"
test -s "$full/licenses/rust/COPYRIGHT-library.html"
ls -d "$full"/licenses/crates/ureq-*
"$runcil" licenses --self > full.licenses
test "$("$runcil" run hello.rcl --name Runcil)" = '"Runcil"'
for target in linux/amd64 linux/arm64 darwin/arm64 darwin/amd64; do
    program=hello-$(echo "$target" | tr / -)
    "$runcil" build --target "$target" -o "$program" hello.rcl
    "$runcil" licenses --target "$target" > "$program.licenses"
    grep -q '^==> rust/COPYRIGHT-library.html <==$' "$program.licenses"
    ls -l "$program" "$program.licenses"
    mkdir "$program-library"
    "$runcil" build --emit library --target "$target" -o "$program-library/libhello.so" hello.rcl
    grep -q '^const runcil_library \*hello_library(void);$' "$program-library/hello.h"
    ls -l "$program-library"
done
"$runcil" build -o hello hello.rcl
test "$(./hello --name Runcil)" = '"Runcil"'

echo "The bare binary"
export RUNCIL_CACHE="$work/bare-cache"
"$bare" fmt --check hello.rcl
"$bare" check hello.rcl
"$bare" licenses --self > bare.licenses
cmp full.licenses bare.licenses
grep -q '^==> LICENSE <==$' bare.licenses
grep -q '^==> crates/ureq-.*/LICENSE-MIT <==$' bare.licenses
ls -l bare.licenses
if "$bare" run --offline hello.rcl 2> run.err; then
    echo "The bare binary ran a scenario without a kit and a pack." >&2
    exit 1
fi
cat run.err
test "$(grep -c '^  .*/kit-.*\.tar\.zst$' run.err)" = 1
test "$(grep -c '^  .*/pack-.*\.tar\.zst$' run.err)" = 1
