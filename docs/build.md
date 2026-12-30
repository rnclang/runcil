# Building a program

`runcil build` turns a scenario into one program for a target. The program
holds the scenario and the part of the runtime that it uses, and nothing
else. It needs neither `runcil` nor a library on the machine that runs it,
apart from the system library on macOS.

```sh
runcil build deploy.rcl                       # ./deploy, for this machine
runcil build -o deploy-arm --target linux/arm64 deploy.rcl
runcil build --emit llvm-ir deploy.rcl        # ./deploy.ll
runcil build --emit library deploy.rcl        # ./libdeploy.so and ./deploy.h
```

## Options

```text
runcil build [-o file] [--target os/arch] [--emit kind] [--link mode] [--libc name] [--manifest file] [--offline] [--no-cache] scenario.rcl
```

| Option | Meaning |
|---|---|
| `-o file` | The output. Without it, the name of the scenario without `.rcl`, in the working directory. With `--emit`, the name ends with `.plan.json`, `.ll` or `.bc`, and a library is `lib<name>.so` or `lib<name>.dylib` |
| `--target os/arch` | The target, from the table below. Without it, this machine |
| `--emit kind` | `plan`, the plan as JSON; `llvm-ir`, the module as text; `llvm-bc`, the module as bitcode; `library`, a shared library for a program that runs the scenario itself ([Library](library.md)); `bin`, the program, the default |
| `--link mode` | `merged` or `objects`, below. Without it, the variable `RUNCIL_LINK`, and without that, `merged`. A library has one link mode |
| `--libc name` | `glibc`, the default, or `musl`: the C library of the program that loads a library for Linux |
| `--manifest file` | Also write a file that says what the program is and what it was built from (section "The manifest of a build") |
| `--offline` | Never download a kit or a pack. `RUNCIL_OFFLINE=1` does the same |
| `--no-cache` | Take no program from the build cache and put none into it. The build works in a new directory of the cache directory and removes it |
| `--lang native` | Reserved for other target languages. `native` is its only value |

Pass an option value as the next argument. Long options also accept
`=`, as in `--target=linux/amd64`. Use `-o program` for the output.

The output must be a different file from the inputs: the source, its
imports, its templates and the files of `@embed`, `runcil.yaml` and `runcil.lock`. For a source with
no extension in the working directory, choose a name with `-o`. The
command writes a new file beside the output and renames it into place,
so an error, such as a full disk, leaves the old output as it was. The new
file has the permissions of the old one. If the output is a link, the file
that it points to is replaced. A file that you may not write is an error. A
program already running keeps its old file.

For a standalone scenario the directory of the source is the project
root. The plan and the program record just the file name. Diagnostics
from the build command show the path given on the command line.

The target selects the source first: `@build` and `@unit.build` keep an
import, a declaration or a step only for the targets of their condition,
and a removed import is not read. The scenario is then checked with the
profile of the target, so a scenario that uses something the target lacks
fails before anything is built. A step that the target removes uses
nothing. A scenario
with an error ends the command with the status 3. An invalid command line,
a scenario that cannot be read, or an output that cannot be written, ends it
with 2. A build that fails ends it with 1.

## The version of runcil

The standard packages and the runtime come with `runcil`, so another version
can build another program from the same files. A project can name the versions
that it accepts, in `runcil.yaml`:

```yaml
language: 1
tool: "^0.1"
```

Every command that reads this file reports `RCL2111` before any other
error if the CLI version falls outside the range. `"^0.1"` accepts every
0.1 release. `"0.1.0"` accepts only 0.1.0.

Run `runcil --version` to check the version. A build from source uses
the workspace version in [Cargo.toml](../Cargo.toml). A project pinned to
`"0.0.0"` rejects 0.1.0 even when you build it from source.

`runcil run` with a program that was built before does not look at the key. The
record of a run and `--describe` name the version that built the program.

## Targets

| Target | Program |
|---|---|
| `linux/amd64` | ELF for x86-64, statically linked with musl |
| `linux/arm64` | ELF for AArch64, statically linked with musl |
| `darwin/arm64` | Mach-O for Apple silicon, for macOS 11 or later, with an ad-hoc signature |
| `darwin/amd64` | Mach-O for Intel Macs, for macOS 11 or later, with an ad-hoc signature |

A Linux program runs on every distribution and in an empty container. Every
host builds for every target: a Mac builds a Linux program without Docker
and without a cross toolchain.

## What a build does

1. It parses the scenario, selects the source for the target, and checks
   it with the profile of the target into a plan. No condition of `@build`
   reaches the plan or the program.
2. It writes the LLVM module of the plan, `scenario.ll`, with the triple, the
   data layout and the declarations that the pack of the target gives.
3. `llvm-as` of the kit turns the text into bitcode.
4. `lld` of the kit links the bitcode with the runtime of the pack, with the
   arguments that `pack.json` gives for the link mode, and leaves out debug
   sections and local symbols. A panic backtrace of the program therefore
   shows no function names.
5. The program goes into the build cache and is copied to the place of
   `-o`.

The tools run in a work directory with relative names and an empty
environment. The same scenario, the same `runcil` and the same target give
the same bytes: nothing in the program depends on the time or on a path of
the machine that built it.

`build` and `run` share the build cache ([run.md](run.md), section "The
build cache"). If the cache has the program for the module of the scenario,
the target, the parts and the link mode, `build` copies it and links
nothing. After `runcil run scenario.rcl`, `runcil build --link objects`
writes the same bytes that `run` executed. `runcil build` without
`--link` makes a merged program, which is another entry. `--emit` writes
nothing into the cache.

## The manifest of a build

A team that builds a program in CI and starts it as root on its servers wants
to know there what the program is. `--manifest` writes this next to the
program:

```sh
runcil build -o site --target linux/amd64 --manifest site.manifest.json site.rcl
```

```json
{
  "version": 1,
  "program": {
    "sha256": "5f0c…",
    "size": 3125248
  },
  "target": "linux/amd64",
  "link": "merged",
  "tool": "runcil 0.3.1",
  "language": 1,
  "pack": "b81e…",
  "verified": true,
  "entry": "site.rcl",
  "files": {
    "site.rcl": "9a4d…",
    "templates/site.conf": "03bb…"
  }
}
```

| Field | Value |
|---|---|
| `version` | The version of this form |
| `program` | The SHA-256 and the size in bytes of the program |
| `target`, `link` | The target and the link mode |
| `tool` | The name and the version of the tool |
| `language` | The language version |
| `pack` | The SHA-256 of the archive of the pack, as in `toolchain.lock`. For a pack from `RUNCIL_TOOLCHAIN` it is that of its `pack.json` |
| `verified` | `false` if the kit or the pack came from `RUNCIL_TOOLCHAIN`: no released archive vouches for it |
| `entry`, `files` | The entry file, and the SHA-256 of every file of the project that is in the program, as in the [record of a run](https://github.com/rnclang/rnclang/blob/master/spec/tool.md) |

With `--manifest`, `runcil` compares the files of the kit and of the pack with
their digests before it builds, and a damaged one ends the command. It takes no
program from the build cache then: the cache does not know which files a
program was made of.

The manifest has no time, no path of the machine that built it and no digest of
the kit, which is another one on each system. So a second build gives the same
manifest, also on another machine, and a person can check a program by building
it again. `runcil` does not read git: a team that wants the commit in the
signed data signs it too.

`runcil` signs nothing. Sign the manifest with the tool of your releases. With
`ssh-keygen` it is:

```sh
ssh-keygen -Y sign -f release_key -n runcil-build site.manifest.json
```

A server that has the public key in `allowed_signers` checks the signature, and
then the digest of the program:

```sh
ssh-keygen -Y verify -f allowed_signers -I release@example.com \
    -n runcil-build -s site.manifest.json.sig < site.manifest.json &&
    echo "$(jq -r .program.sha256 site.manifest.json)  site" | sha256sum -c &&
    ./site
```

## Link modes

| Mode | What `lld` links |
|---|---|
| `merged` | The bitcode of the scenario and `rt.bc`, the runtime as bitcode. The two are optimized as one module. The default of `build` |
| `objects` | The bitcode of the scenario and `rt.a`, the runtime as native objects. Faster to link. The default of `run` |

Both modes remove unreachable code. For example, a program without an
`exec` step omits the `exec` operation. The local machine interface can
still reference its process launcher. A program behaves the same in both
modes. [Measurements](measurements.md) has the sizes and the link times of
sample programs.

## The toolchain

A build needs two parts besides `runcil`: the kit of the machine that builds,
with `llvm-as` and `lld`, and the pack of the target, with the runtime.
The [full archive](install.md) of a release holds the kit of its system and
the packs of all targets. Keep its `bin/` and `lib/` together. The bare
binary of a release fetches a missing part on first use and accepts it only
with the SHA-256 digest of its `toolchain.lock`. A `runcil` from a checkout
fetches parts once `toolchain.lock` of the checkout names published archives.

```text
runcil toolchain list                         The parts that are present, and the missing ones
runcil toolchain fetch [--target os/arch [--libc name] | --all] [--offline]
                                              Download the kit and the packs ahead of time
runcil toolchain install <file>...            Install archives that were copied by hand
runcil toolchain verify                       Check the files of every part against its manifest
runcil toolchain clean [--all]                Remove the parts of the cache that nobody needs, or every part
runcil licenses [--target os/arch]            Print the notices of the runtime in a program for a target
runcil licenses --self                        Print the notices of runcil itself, in a release
```

A target for Linux has two packs. The one with musl links programs, and
libraries for programs with musl. `toolchain list` shows the other one as
`linux/amd64-glibc`, and `toolchain fetch --libc glibc` downloads it ahead of
time.

On a machine without network, `runcil toolchain fetch --offline` names the
files to copy, and `runcil toolchain install` checks and unpacks them.

`runcil toolchain` and `runcil cache` keep files for `runcil` itself. If they
cannot write or remove one, they end with 1, not with the 2 of a command that
cannot write its result.

`verify` compares every file with its digest and looks whether you can execute
the programs of a kit. A copy of the cache through a zip archive, for example,
loses that right. For each damaged part it names the way out:

- `runcil toolchain fetch`, with `--target` for a pack, replaces a part of the
  cache that builds on this machine take. `runcil toolchain install` does the
  same without a network.
- `runcil toolchain clean` removes a part of the cache that they do not take:
  one of an older `runcil`, a kit for another machine, or a second copy of a
  part next to the binary. Of the last two it removes only damaged ones.
- A damaged part of a full archive needs the archive again. Unpack it anew.

| Variable | Meaning |
|---|---|
| `RUNCIL_CACHE` | The cache directory. Without it, `$XDG_CACHE_HOME/runcil` if that variable holds an absolute path, else `~/Library/Caches/runcil` on macOS and `~/.cache/runcil` elsewhere |
| `RUNCIL_TOOLCHAIN` | Directories with unpacked packs and kits, separated by `:`, which come before the cache. They are not verified, and a warning says so. A release of `runcil` refuses the variable |
| `RUNCIL_OFFLINE` | `1` forbids downloads |
| `RUNCIL_LINK` | The link mode of every command that is not given `--link` |
| `RUNCIL_CACHE_SIZE` | The size limit of the build cache, such as `512MiB`. 1 GiB without it |

For a development checkout, see [Packs and kits](../AGENTS.md#packs-and-kits).

## Constant expressions

`runcil build --emit=plan` shows the checked expressions used by the
native backend. For this scenario the binding holds the integer `3`.
The expression that reads `port` runs when the program starts.

```rcl
param port = 8000

values:
    offset: 1 + 2
output: port + offset
```

To compare both evaluation paths in a test, build the same source twice.

```sh
runcil build --emit=plan -o folded.json main.rcl
RUNCIL_FOLD=off runcil build --emit=plan -o computed.json main.rcl
```

The second plan retains the addition. Both builds check constants for
errors, including in arguments and guards. An unused branch within a
constant expression stays lazy. Calls that need a record layout still
run in the generated program.
