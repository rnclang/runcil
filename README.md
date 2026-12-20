# runcil

`runcil` checks, formats, runs and builds [Runcil](https://github.com/rnclang/rnclang)
scenarios. It compiles a `.rcl` scenario to LLVM, links it with the
[Runcil runtime](https://github.com/rnclang/runtime), and produces one
executable. Linux programs are static. On macOS they use the system library.

The first working subset supports parameters, values, messages, commands,
guards and an output. Releases are still in preparation. To build from
source, follow [Packs and kits](AGENTS.md#packs-and-kits) with the runtime
commit pinned as `RUNTIME_REVISION` in [CI](.github/workflows/ci.yml).

## Run a scenario

The [greeting example](examples/hello.rcl) takes a name, prints a greeting
and runs `echo` if the name is present. With `runcil` on your path, try it
from the root of this repository.

```sh
runcil fmt --check examples/hello.rcl
runcil check examples/hello.rcl
runcil run examples/hello.rcl --name World
runcil build -o hello examples/hello.rcl
./hello --name=
runcil build --target linux/arm64 -o hello-arm64 examples/hello.rcl
```

The greeting and progress go to standard error. Standard output holds
the result as JSON, `"success"` for World and `"skipped"` for an empty
name. [Run](docs/run.md) explains the cache and [Build](docs/build.md)
lists the targets and offline options.

CI builds the [full archive layout](tests/prepare-archive.sh) with
verified local packs and a host kit. The [offline check](tests/check-archive.sh)
uses that layout with only `echo` on the scenario's path. It checks both
link modes, a second run from the cache and a program for another CPU.

## Project

`runcil` is written in Rust. It replaces
[godexer](https://github.com/go-extras/godexer), which stays as the working
implementation in Go. `runcil` is not compatible with godexer: it reads
neither GDX scenarios nor the YAML form of godexer, and it has no converter
for them.

Runcil has three repositories:

- [rnclang/rnclang](https://github.com/rnclang/rnclang): the specification of the language.
- [rnclang/runcil](https://github.com/rnclang/runcil): the `runcil` command.
- [rnclang/runtime](https://github.com/rnclang/runtime): the runtime that every built program
  contains.
