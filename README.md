# runcil

`runcil` checks, formats, lints, runs and builds [Runcil](https://github.com/rnclang/rnclang)
scenarios. It compiles a `.rcl` scenario to LLVM, links it with the
[Runcil runtime](https://github.com/rnclang/runtime), and produces one static program.

```sh
runcil run scenario.rcl
runcil build -o app scenario.rcl
runcil build --target linux/arm64 scenario.rcl
```

`runcil` is written in Rust. It replaces
[godexer](https://github.com/go-extras/godexer), which stays as the working
implementation in Go. `runcil` is not compatible with godexer: it reads
neither GDX scenarios nor the YAML form of godexer, and it has no converter
for them.

**Status:** design. There is nothing to install yet.

Runcil has three repositories:

- [rnclang/rnclang](https://github.com/rnclang/rnclang): the specification of the language.
- [rnclang/runcil](https://github.com/rnclang/runcil): the `runcil` command, which checks, formats,
  lints, runs and builds scenarios.
- [rnclang/runtime](https://github.com/rnclang/runtime): the runtime that every built program
  contains.
