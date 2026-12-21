# Install Runcil from source

The [installer](../install-runcil.sh) builds the compiler, the LLVM tools
for your computer (the kit), and the runtime for the programs you build
(the pack). Use it while release archives are in preparation.

## What you need

Use Bash on macOS or a Linux distribution with glibc, on x86-64 or ARM64.
You need a network connection during installation. The script runs as
your user and leaves your shell startup files alone.

- **macOS** — Install the Command Line Tools with `xcode-select --install`
  and wait for the installation to finish. If you use Homebrew, run
  `brew install rustup zstd` for whichever tools you still need.
- **Linux** — Install Git, a C toolchain, curl, CA certificates, tar with
  gzip and xz support, and zstd. On Debian or Ubuntu the packages are
  `git build-essential curl ca-certificates tar gzip xz-utils zstd`.
  Install [rustup](https://rustup.rs/) for your user.

The script uses rustup to install the pinned Rust toolchain, components
and targets. They stay in your rustup installation for future builds.
If you set `RUNCIL_TOOLCHAIN` for development, unset it in this shell first.

## Install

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

The installer fetches the exact compiler commit named in the script and
the runtime commit pinned by that compiler. It uses the project's
[archive builder](../tests/prepare-archive.sh) to record the local
archive digests and install the verified parts. It runs a greeting
offline before creating the destination. A failed build leaves the
destination free for a retry.

## Verify the installation

Run these commands in a new directory. You can disconnect from the
network after installation.

```sh
runcil version
runcil toolchain list
runcil toolchain verify
printf 'output: "Hello, world!"\n' >hello.rcl
runcil fmt --check hello.rcl
runcil check hello.rcl
runcil run --offline hello.rcl
runcil build --offline -o hello hello.rcl
./hello
```

Both runs print `"Hello, world!"` as JSON on standard output. Progress
goes to standard error. The [template example](../README.md#render-a-text-template)
also exercises `runcil test`.

With the Linux x86-64 pack installed, you can build on your current
machine and run the resulting file on Linux x86-64.

```sh
runcil build --offline --target linux/amd64 -o hello-linux hello.rcl
```

The generated program needs no Runcil installation. A scenario that
calls an external command needs that command on the target.

## Update or remove

The installer refuses any existing destination, including a dangling
symlink. Install a new revision side by side and try its printed
`export PATH` command in the current shell.

```sh
bash install-runcil.sh --prefix "$HOME/.local/opt/runcil-next" --linux-amd64
export PATH="$HOME/.local/opt/runcil-next/bin:$PATH"
runcil toolchain verify
```

For future shells, add the chosen `export` line to your shell startup
file. To uninstall, remove that line and delete just the installation
directory you chose. Its verified files are read-only. If needed, make
that directory writable by its owner first. The [build cache](build.md#the-toolchain)
is separate.

## Troubleshooting

- If the shell cannot find `runcil`, run the printed `export` command
  in that shell. `command -v runcil` shows which copy you are using.
- If a kit or pack is missing, keep `bin/` and `lib/` together. Run
  `runcil toolchain list` and check the target. For another target, see
  [Packs and kits](../AGENTS.md#packs-and-kits).
- If you only need `fmt` and `check`, a checkout with the pinned Rust
  toolchain and `cargo build --locked --release -p runcil` gives you
  `target/release/runcil`. Commands that link programs (`run`, `test`
  and `build`) also need a kit and a pack. The repository's default
  `toolchain.lock` has no published archives yet.
