#!/usr/bin/env bash
# Build Runcil from its sources and install it for the current user.
set -euo pipefail

revision=
prefix="$HOME/.local/opt/runcil"
linux_amd64=no

usage() {
    cat <<'HELP'
Usage: bash install-runcil.sh [--rev REV] [--linux-amd64] [--prefix DIR]

Install the compiler, the host kit and the native runtime pack.
  --rev REV      Build this tag, branch or full commit id. The default is
                 the newest release, and master before the first one.
  --linux-amd64  Also install the runtime pack for 64-bit x86 Linux.
  --prefix DIR   Use a new absolute path (default $HOME/.local/opt/runcil).
  -h, --help     Show this help.
HELP
}

fail() { printf 'install-runcil: %s\n' "$*" >&2; exit 1; }

while [ "$#" -gt 0 ]; do
    case "$1" in
        --linux-amd64) linux_amd64=yes ;;
        --rev)
            [ -n "${2:-}" ] || fail "--rev needs a tag, a branch or a commit"
            revision=$2
            shift
            ;;
        --prefix)
            [ "$#" -ge 2 ] || fail "--prefix needs a directory"
            prefix=$2
            shift
            ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; fail "unknown option $1" ;;
    esac
    shift
done
case "$prefix" in
    /*) ;;
    *) fail "--prefix needs an absolute path" ;;
esac
while [[ $prefix == */ && $prefix != / ]]; do prefix=${prefix%/}; done
[ ! -e "$prefix" ] && [ ! -L "$prefix" ] || fail "$prefix already exists. Choose a new --prefix."
[ -z "${RUNCIL_TOOLCHAIN+x}" ] || fail "Unset RUNCIL_TOOLCHAIN first. This build uses its bundled tools."

unset CDPATH CARGO_TARGET_DIR CARGO_BUILD_TARGET RUSTUP_TOOLCHAIN RUNCIL_SPEC_DIR
unset RUNCIL_CACHE RUNCIL_RELEASE RUNCIL_OFFLINE RUNCIL_LINK
if [ "$(uname -s)" = Darwin ]; then
    xcode-select -p >/dev/null 2>&1 || fail "Run xcode-select --install and wait for it to finish."
elif [ "$(uname -s)" = Linux ]; then
    command -v xz >/dev/null || fail "Install xz so tar can unpack the Rust tools."
fi
# Prefer rustup's cargo and rustc even when Homebrew's Rust comes first.
if ! command -v rustup >/dev/null; then
    if [ -x "$HOME/.cargo/bin/rustup" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    elif command -v brew >/dev/null && rustdir=$(brew --prefix rustup 2>/dev/null); then
        export PATH="$rustdir/bin:$PATH"
    fi
fi
for exe in rustup git cc curl tar zstd; do
    command -v "$exe" >/dev/null || fail "Missing $exe. See docs/install.md for prerequisites."
done
rustup_bin=$(dirname "$(command -v rustup)")
export PATH="$rustup_bin:$PATH"
parent=$(dirname "$prefix")
mkdir -p "$parent"
work=$(mktemp -d "$parent/.runcil-build.XXXXXXXX")
cleanup() {
    # The pack installer makes some directories read-only.
    chmod -R u+w "$work" 2>/dev/null || true
    rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

checkout() {
    local repo=$1 rev=$2
    git init --quiet "$work/$repo"
    git -C "$work/$repo" fetch --quiet --depth=1 --no-tags "https://github.com/rnclang/$repo.git" "$rev" ||
        fail "Cannot fetch the revision $rev of $repo"
    git -C "$work/$repo" checkout --quiet --detach FETCH_HEAD
    commit=$(git -C "$work/$repo" rev-parse HEAD)
    [[ ! $rev =~ ^[0-9a-f]{40}$ ]] || [ "$commit" = "$rev" ] || fail "Unexpected revision of $repo"
}

# The tag v<version> with the highest version. A tag of the kits or of a
# version that is not final does not count.
newest_release() {
    git ls-remote --tags --refs https://github.com/rnclang/runcil.git |
        sed -n 's|^.*[[:space:]]refs/tags/\(v[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*\)$|\1|p' |
        sort -t . -k 1.2,1n -k 2,2n -k 3,3n | tail -n 1
}

if [ -z "$revision" ]; then
    revision=$(newest_release)
    revision=${revision:-master}
fi
printf 'Fetching Runcil %s and its runtime.\n' "$revision"
checkout runcil "$revision"
built="$revision ($commit)"
printf 'Building Runcil %s.\n' "$built"
cd "$work/runcil"
# The compiler pins both runtime crates and the pack to one revision.
runtime_rev=$(sed -n 's/^rcl-spec = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)
[[ $runtime_rev =~ ^[0-9a-f]{40}$ ]] || fail "Cannot find the runtime revision"
checkout runtime "$runtime_rev"

rustup toolchain install --no-self-update
host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
    x86_64-apple-darwin|aarch64-apple-darwin) native=$host ;;
    x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) native="${host%-gnu}-musl" ;;
    *) fail "No Runcil kit for $host" ;;
esac
linux=x86_64-unknown-linux-musl
# ring in the runtime compiles C. With these flags it needs no headers of
# musl for a Linux pack. clang builds for every target, gcc for its own only.
if command -v clang >/dev/null; then
    bare="clang -ffreestanding -nostdlibinc -U__musl__ -DRING_CORE_NOSTDLIBINC=1"
elif [ "$linux_amd64" = yes ] && [ "$native" != "$linux" ]; then
    fail "Install clang. The gcc of this machine cannot build for x86-64."
else
    bare="cc -ffreestanding -DRING_CORE_NOSTDLIBINC=1"
fi
export CC_x86_64_unknown_linux_musl=$bare CC_aarch64_unknown_linux_musl=$bare
# The archive helper uses Cargo's dev profile for the CLI. Keep the
# installation small. Runtime packs use their own optimized profile.
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_INCREMENTAL=0
(
    cd "$work/runtime"
    rustup toolchain install --no-self-update
    cargo xtask spec
    printf 'Building the runtime for %s.\n' "$native"
    cargo xtask pack --target "$native" >/dev/null
    if [ "$linux_amd64" = yes ] && [ "$native" != "$linux" ]; then
        printf 'Building the runtime for %s.\n' "$linux"
        cargo xtask pack --target "$linux" >/dev/null
    fi
)
printf 'Preparing the compiler and host kit for %s.\n' "$host"
cargo xtask kit --host "$host" >/dev/null
HOST="$host" bash tests/prepare-archive.sh "$work/full" "$work/runtime/target/packs"

# Exercise the verified layout away from both checkouts with an empty cache.
cp examples/hello.rcl "$work/"
cd "$work"
export RUNCIL_CACHE="$work/check-cache" RUNCIL_OFFLINE=1
compiler="$work/full/bin/runcil"
"$compiler" toolchain verify
"$compiler" fmt --check hello.rcl
"$compiler" check hello.rcl
result=$("$compiler" run hello.rcl --name World)
[ "$result" = '"success"' ] || fail "The greeting example returned $result"
if [ "$linux_amd64" = yes ]; then
    "$compiler" build --target linux/amd64 -o hello-linux hello.rcl
fi

# Reserve the destination only after verification. A concurrent install
# that won the race owns the directory, even if it is still empty.
cd "$parent"
mkdir "$prefix"
if ! mv "$work/full/lib" "$prefix/"; then
    rmdir "$prefix"
    exit 1
fi
if ! mv "$work/full/bin" "$prefix/"; then
    mv "$prefix/lib" "$work/full/"
    rmdir "$prefix"
    exit 1
fi
printf 'Installed Runcil %s in %s\n' "$built" "$prefix"
printf 'export PATH=%q:%s\n' "$prefix/bin" "\$PATH"
