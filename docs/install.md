# Install Runcil

A [release](https://github.com/rnclang/runcil/releases) has two forms of
`runcil` for each system:

| Form | File | For |
|---|---|---|
| Full archive | `runcil-<version>-<system>.tar.zst` | Everyone who runs, tests or builds scenarios. It holds `runcil`, the LLVM tools for your computer (the kit) and the runtime for all four targets (the packs), so nothing needs the network later |
| Bare binary | `runcil-<version>-<system>` | `check`, `fmt` and `lint`, in an editor, a commit hook or a CI job. One file, no unpacking |

Take the full archive if you are not sure. `runcil run` builds a program, so
it needs the kit and the pack of your computer, as `test` and `build` do.
The bare binary downloads both on its first `run`, `test` or `build`, checks
them against the digests that it was built with, and keeps them in its
[cache](build.md#the-toolchain).

Look for a tag such as `v0.1.0`. Tags starting with `kit-` contain only the
LLVM tools. If your system or revision has no CLI release,
[install from source](#install-from-source).

| System | Name in the files | Needs |
|---|---|---|
| Linux on x86-64 | `linux-amd64` | glibc for `run`, `test` and `build` |
| Linux on ARM64 | `linux-arm64` | glibc for `run`, `test` and `build` |
| macOS on Apple silicon | `darwin-arm64` | macOS 11 or later |
| macOS on Intel | `darwin-amd64` | macOS 11 or later |

The Linux binary is static. On Alpine and other systems without glibc it
checks, formats and lints, but the kit does not run there. Programs that
`runcil build` makes run on any Linux.

## Download and verify

Set the version and your system, then download the archive and the digests.

```sh
version=0.1.0
system=linux-amd64
url=https://github.com/rnclang/runcil/releases/download/v$version
curl -fLO "$url/runcil-$version-$system.tar.zst"
curl -fLO "$url/SHA256SUMS"
```

Compare the digest. It must print `OK` for the archive. On Linux:

```sh
sha256sum --ignore-missing --check SHA256SUMS
```

On macOS:

```sh
shasum -a 256 --ignore-missing --check SHA256SUMS
```

The digests show that the download is complete. To see that the files come
from the release workflow of this repository, check the provenance
attestation with the [GitHub CLI](https://cli.github.com/):

```sh
gh attestation verify "runcil-$version-$system.tar.zst" --repo rnclang/runcil \
  --source-ref "refs/tags/v$version"
```

or the signature of `SHA256SUMS` with
[cosign](https://docs.sigstore.dev/cosign/system_config/installation/):

```sh
curl -fLO "$url/SHA256SUMS.sigstore.json"
cosign verify-blob --bundle SHA256SUMS.sigstore.json \
  --certificate-identity "https://github.com/rnclang/runcil/.github/workflows/release.yml@refs/tags/v$version" \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  SHA256SUMS
```

Either check is enough. There is no key to download: both look for this
repository and this tag, so an older release under a new name does not pass.

## Install the full archive

Unpacking needs `zstd`. The archive holds one directory; keep `bin/` and
`lib/` in it together, because `runcil` finds its kit and its packs by that
layout.

```sh
mkdir -p ~/.local/opt
zstd -dc "runcil-$version-$system.tar.zst" | tar -xf - -C ~/.local/opt
export PATH="$HOME/.local/opt/runcil-$version-$system/bin:$PATH"
```

The last command sets `PATH` for this shell. A new shell will not have
the `version` and `system` variables. While both are set, use this command
to print a line with their values filled in.

```sh
printf 'export PATH="$HOME/.local/opt/runcil-%s-%s/bin:$PATH"\n' "$version" "$system"
```

Copy the **printed line** into your shell startup file. It leaves `HOME`
and `PATH` for each new shell to expand. Replace the line when you upgrade.
A link to `bin/runcil` from a directory on your `PATH` works too.

## Install the bare binary

Download and verify `runcil-$version-$system` in the same way, then make it
executable:

```sh
mkdir -p ~/.local/bin
install -m 755 "runcil-$version-$system" ~/.local/bin/runcil
```

`check`, `fmt` and `lint` never use the network. `runcil toolchain fetch`
downloads the kit and the pack before the first run needs them, and
`runcil toolchain fetch --all` the packs of all targets. On a machine
without a network, `runcil toolchain fetch --offline` names the files to copy
and `runcil toolchain install` checks and unpacks them.

A download that breaks off, or that brings no data for 30 seconds, starts
again, twice at most. Then the command fails and names the address and the
reason. `HTTPS_PROXY` and `NO_PROXY` name a proxy.

## On macOS

The binaries are not notarized by Apple. A binary that `curl` downloaded, or
that the commands above unpacked, starts. macOS refuses to start a bare
binary that a browser downloaded. Verify it, then remove the mark of the
browser:

```sh
xattr -d com.apple.quarantine "runcil-$version-$system"
```

## Verify the installation

Run these commands in a new directory. With the full archive you can
disconnect from the network first.

```sh
runcil version
runcil toolchain list
runcil toolchain verify
printf 'output: "Hello, world!"\n' >hello.rcl
runcil fmt --check hello.rcl
runcil check hello.rcl
runcil run hello.rcl
runcil build -o hello hello.rcl
./hello
```

`version` prints the version of `runcil` and of the language, the commit of
the specification, the tag of the runtime and the Rust release of the kit.
Both runs print `"Hello, world!"` as JSON on standard output. Progress goes
to standard error. The [example of the README](../README.md#a-first-scenario)
also has a test for `runcil test`.

`runcil build --target linux/amd64` builds a program for another system from
yours. The program needs no Runcil installation. A scenario that calls an
external command needs that command on the target. `runcil licenses --target
linux/amd64` prints the notices of the runtime that such a program holds, for
a product that ships it.

The license of `runcil` and of the crates in it are in `LICENSE` and
`licenses/` of the full archive. The bare binary holds the same texts:
`runcil licenses --self` prints them.

## Update or remove

Unpack a new version next to the old one and change the `PATH`. To remove a
version, delete its directory. The [build cache](build.md#the-toolchain) is
separate: `runcil cache clean` empties it.

The bare binary keeps the parts that it downloaded in the cache, and a new
version downloads its own. `runcil toolchain clean` removes those that the
version you run does not use, and with `--all` every part. The files are
read-only, so a plain `rm -r` of the cache directory fails.

## Install from source

The [installer](../install-runcil.sh) builds the compiler, the kit and the
pack for your own machine. It takes the newest release, or `master` before
the first release. `--rev` names another tag, branch or full commit id.

### What you need

Use Bash on macOS or a Linux distribution with glibc, on x86-64 or ARM64.
You need a network connection during installation. The script runs as
your user and leaves your shell startup files alone.

- **macOS** — Install the Command Line Tools with `xcode-select --install`
  and wait for the installation to finish. If you use Homebrew, run
  `brew install rustup zstd` for whichever tools you still need.
- **Linux** — Install Git, a C toolchain, curl, CA certificates, tar with
  gzip and xz support, and zstd. On Debian or Ubuntu the packages are
  `git build-essential curl ca-certificates tar gzip xz-utils zstd`.
  Install [rustup](https://rustup.rs/) for your user. On ARM64,
  `--linux-amd64` also needs `clang`.

The script uses rustup to install the pinned Rust toolchain, components
and targets. They stay in your rustup installation for future builds.
If you set `RUNCIL_TOOLCHAIN` for development, unset it in this shell first.

### Run the installer

Download the script and inspect it before running it. If you have a
checkout of this repository, use the script at its root instead.

```sh
curl -fL https://raw.githubusercontent.com/rnclang/runcil/master/install-runcil.sh -o install-runcil.sh
bash install-runcil.sh
export PATH="$HOME/.local/opt/runcil/bin:$PATH"
```

The default installation builds programs for your own machine. To also
build for Linux x86-64 from a Mac or Linux ARM64, use
`bash install-runcil.sh --linux-amd64` in place of the second command.
Linux x86-64 hosts already have that pack.

The installer prints the commit of the compiler that it builds, and takes
the runtime commit that this compiler pins. It uses the project's
[archive builder](../tests/prepare-archive.sh) to record the local
archive digests and install the verified parts. It runs a greeting
offline before creating the destination. A failed build leaves the
destination free for a retry.

### Install another revision from source

The installer refuses any existing destination, including a dangling
symlink. Install a new revision side by side and try its printed
`export PATH` command in the current shell.

```sh
bash install-runcil.sh --rev master --prefix "$HOME/.local/opt/runcil-next"
export PATH="$HOME/.local/opt/runcil-next/bin:$PATH"
runcil toolchain verify
```

The verified files of such an installation are read-only. To remove it, make
its directory writable first (`chmod -R u+w`) and delete just that directory.

## Troubleshooting

- If the shell cannot find `runcil`, run the printed `export` command
  in that shell. `command -v runcil` shows which copy you are using.
- If a kit or pack is missing, keep `bin/` and `lib/` together. Run
  `runcil toolchain list` and check the target. For another target, see
  [Packs and kits](../AGENTS.md#packs-and-kits).
- If you only need `fmt` and `check`, a checkout with the pinned Rust
  toolchain and `cargo build --locked --release -p runcil` gives you
  `target/release/runcil`. Commands that link programs (`run`, `test`
  and `build`) also need a kit and a pack.
